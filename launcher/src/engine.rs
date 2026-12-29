//! Talking to vi-bench's engine (`m0/bench.py`, Python): finding it, one-shot commands that answer with
//! one JSON line, and a benchmark run whose JSON-lines events arrive on a channel.
//!
//! Packaged: `<launcher dir>\engine\bench.py` with `<launcher dir>\engine\python\python.exe`.
//! From the repository: `m0\bench.py` found above the launcher's folder, with `python` from PATH.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

use serde_json::Value;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct Engine {
    pub python: PathBuf,
    pub bench: PathBuf,
    /// Where results go; None keeps the engine's default (the repository's m0\sessions).
    pub sessions: Option<PathBuf>,
    pub packaged: bool,
}

impl Engine {
    pub fn find() -> Option<Engine> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?.to_path_buf();
        let packaged = dir.join("engine").join("bench.py");
        if packaged.is_file() {
            let py = dir.join("engine").join("python").join("python.exe");
            let docs = std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Documents").join("vi-bench").join("results"));
            return Some(Engine {
                python: if py.is_file() { py } else { PathBuf::from("python") },
                bench: packaged,
                sessions: docs,
                packaged: true,
            });
        }
        let mut d: Option<&Path> = Some(dir.as_path());
        while let Some(p) = d {
            let b = p.join("m0").join("bench.py");
            if b.is_file() {
                return Some(Engine { python: PathBuf::from("python"), bench: b, sessions: None, packaged: false });
            }
            d = p.parent();
        }
        None
    }

    fn command(&self, events: bool, args: &[String]) -> Command {
        let mut c = Command::new(&self.python);
        c.arg("-X").arg("utf8").arg(&self.bench);
        if events {
            c.arg("--events");
        }
        c.args(args);
        if let Some(s) = &self.sessions {
            c.env("VIBENCH_SESSIONS", s);
        }
        c.env("PYTHONIOENCODING", "utf-8");
        c.current_dir(self.bench.parent().unwrap_or(Path::new(".")));
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        c.creation_flags(CREATE_NO_WINDOW);
        c
    }

    /// Runs a command to its end; its last stdout line is its JSON result.
    pub fn call(&self, args: &[&str]) -> Result<Value, String> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let out = self.command(false, &args).output().map_err(|e| format!("can't start the engine ({}): {e}", self.python.display()))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let last = text.lines().rev().find(|l| l.trim_start().starts_with('{'));
        match last {
            Some(l) => serde_json::from_str(l).map_err(|e| format!("engine answer unreadable: {e}")),
            None => {
                // of a Python error, the last line says what it was
                let err = String::from_utf8_lossy(&out.stderr);
                Err(format!("The engine gave no answer: {}", err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it said nothing").trim()))
            }
        }
    }

    /// Starts a long command with --events; each JSON line arrives on the receiver as it is printed.
    pub fn start(&self, args: Vec<String>, wake: impl Fn() + Send + 'static) -> Result<Running, String> {
        let mut child = self.command(true, &args).stdin(Stdio::piped()).spawn().map_err(|e| format!("can't start the engine: {e}"))?;
        let (tx, rx): (Sender<Value>, Receiver<Value>) = channel();
        let stdout = child.stdout.take().ok_or("no engine output")?;
        let stderr = child.stderr.take().ok_or("no engine errors")?;
        let tx2 = tx.clone();
        let (said_all, all_said) = channel::<()>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let v = serde_json::from_str::<Value>(&line)
                    .unwrap_or_else(|_| serde_json::json!({ "ev": "log", "msg": line }));
                if tx.send(v).is_err() {
                    break;
                }
                wake();
            }
            // a crash's traceback comes through stderr: it belongs in the log before the end does
            let _ = all_said.recv_timeout(std::time::Duration::from_secs(2));
            let _ = tx.send(serde_json::json!({ "ev": "exit" }));
            wake();
        });
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx2.send(serde_json::json!({ "ev": "log", "msg": line, "stderr": true })).is_err() {
                    break;
                }
            }
            drop(said_all);
        });
        Ok(Running { child, rx })
    }
}

pub struct Running {
    pub child: Child,
    pub rx: Receiver<Value>,
}

impl Running {
    /// Asks the engine to stop: it closes the game, writes the result of the finished runs and ends by itself.
    pub fn ask_stop(&mut self) -> bool {
        self.child.stdin.as_mut().is_some_and(|i| i.write_all(b"stop\n").and_then(|_| i.flush()).is_ok())
    }

    /// Ends the engine at once, and with it what it started: Windows ends the game and the capture with the engine
    /// (`start_tied` there). Not by a list of child processes, which can name a stranger. Nothing is written any more.
    pub fn stop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Runs `f` on a thread and hands its result back through a receiver (for detect, sessions, compare).
pub fn background<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static, wake: impl Fn() + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
        wake();
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_is_in_the_log_before_the_end() {
        let script = std::env::temp_dir().join(format!("vibench-engine-test-{}.py", std::process::id()));
        // stdout ends first, the reason comes a little later
        let code = "import os, sys, time\nprint('{\"ev\": \"hello\"}', flush=True)\nos.close(1)\ntime.sleep(0.3)\nsys.stderr.write('why\\n')\n";
        std::fs::write(&script, code).unwrap();
        let engine = Engine { python: "python".into(), bench: script.clone(), sessions: None, packaged: false };
        let run = engine.start(vec![], || {}).unwrap();
        let mut got = vec![];
        while let Ok(v) = run.rx.recv_timeout(std::time::Duration::from_secs(20)) {
            let end = v["ev"] == "exit";
            got.push(v);
            if end {
                break;
            }
        }
        let _ = std::fs::remove_file(script);
        assert_eq!(got.iter().map(|v| v["ev"].as_str().unwrap()).collect::<Vec<_>>(), ["hello", "log", "exit"], "{got:?}");
        assert_eq!(got[1]["msg"], "why");
    }
}
