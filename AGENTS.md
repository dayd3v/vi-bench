# vi-bench on the command line

vi-bench benchmarks Xbox Series X/S translation layers on PC. In this document those are called builds, and a build's main exe is its runner. This page covers running benchmarks, reading the results and adding support for a new build. It's mainly written for coding agents.

All commands are run from the folder that contains `bench.py`:

- In a release, that's `engine\`. It has its own Python, so replace `python` with `python\python.exe` in the commands below.
- In the repository, it's `m0\`. You need Python 3.11, and you have to run `package.ps1` once to build the programs. Its requirements are listed at the top of the script.

## Before you start anything

- Ask the user before you start the game, and only run one benchmark at a time. Have them close videos, browsers and other programs that use the GPU.
- Ask before you run `prepare`, because it adds files to the build's folder.
- On NVIDIA cards, the first run of a build triggers a Windows admin prompt to raise the driver's shader memory limit to 2 GB. Let the user know it's coming. `--keep-shader-memory` skips it.
- Benchmarks play on a copy of the user's saves. Never point anything at the original save folder.
- Never submit a PortWatch report. That's up to the user.
- `no_clear_difference` means exactly that. Don't report it as an improvement.

## Running a benchmark

```
python bench.py detect --folder "<build>"
python bench.py prepare --folder "<build>"
python bench.py run --runner "<build>" --set long --runs 1
python bench.py run --plan plan.json
python bench.py sessions --limit 5
python bench.py compare SESSION[:VARIANT] SESSION[:VARIANT]
```

Start with `detect`. If it says the build isn't ready, `prepare` fixes whatever is listed under `fixable`. Anything under `problems` needs the user. Runs take minutes, so start them in the background.

There are three scene sets:

| `--set` | Scenes | Time per run |
|---|---|---|
| `quick` (or `report`) | `street_crowd` | 2 min |
| `medium` (or `short`), the default | `highway_interchange`, `street_crowd`, `street_night_storm`, `fast_drive`, `indoor_day` | 5.5 min |
| `long` | all eight, needed for PortWatch | 7 min |

After a build has changed, its first start usually spends about 5 minutes compiling shaders. Some builds need up to an hour. `--world-timeout` and `--compile-timeout` control how long vi-bench waits.

### Comparing builds or settings

Use a plan file to compare several builds, or one build with different environment variables. The variants take turns, and the first one is the baseline.

```json
{"set": "medium", "runs": 3, "rt": "on", "own_settings": false, "mute": true,
 "variants": [{"name": "stock", "runner": "C:\\builds\\vodka", "env": {}},
              {"name": "heap",  "runner": "C:\\builds\\vodka", "env": {"LARP_HEAP_DIRECT": "1"}}]}
```

Variant names are used as folder names, so they have to be unique and at most 40 characters long. vi-bench rejects plans with unknown fields.

To play only some scenes, or parts of them, add a `scenes` list such as `["fast_drive", "street_crowd:empty_slow"]`. The order in the list doesn't matter.

For a single build you can skip the file and write `--variant base --variant "heap:LARP_HEAP_DIRECT=1"`. Values can't contain commas in this form.

### Settings

By default every run uses the settings PortWatch's Lab asks for: 4K upscaled from 1440p, no frame generation, SDR, an fps overlay, ray tracing on, and the highest frame rate cap the build allows. A variant's `env` is applied on top. If the user has started the build through its own launcher before, vi-bench keeps the paths and language from that launch but drops any tuning.

- `--rt off` turns ray tracing off. Builds that have no switch for it are refused.
- `--own-settings` keeps the build's own tuning and doesn't apply the Lab settings. Ray tracing is then left alone unless you also pass `--rt`.
- `--mute` mutes the game in the Windows volume mixer and unmutes it before closing. If a run is killed, the game can stay muted until the next run.

In a plan, the same options are called `rt`, `own_settings`, `mute` and `keep_shader_memory`.

## Commands

Progress is printed to stderr. The last line on stdout is a JSON object with `exit_code` and `status`.

With `--events` before the command name, progress comes as JSON lines on stdout. You can then stop a run by writing `stop` to stdin. vi-bench closes the game and keeps the runs that were already finished. It does the same if the process reading the events goes away.

| Command | What it does |
|---|---|
| `detect --folder DIR` | Identifies the build and checks if it's ready. `--offline` uses the cached PortWatch list. |
| `prepare --folder DIR` | Installs VISE, the in-game agent and the scene script, and copies the user's saves if that hasn't happened yet. It never replaces a VISE or `xinput1_4.dll` that's already there. If VISE is the same version but lacks the Luau plugin, only the plugin is added. The first time, VISE is downloaded from its official release into the state folder. Without internet, put that zip into the state folder yourself; the error message has the address. |
| `run` | Runs a benchmark, see above. |
| `report --runner DIR` | One run of one build for a PortWatch report. Uses `long` by default. |
| `sessions` | Lists results, newest first. `unfinished` means the session is still running or was killed. Its completed runs are still usable. |
| `compare A B` | Compares two results. You only get verdicts with at least 2 runs on each side. Read `warnings` for differences in settings, GPU, driver or scenes, and for problems within either result. |
| `stutters SESSION` | Shows stutters per variant and scene, and adds them to results from older versions. |
| `framelog SESSION` | Creates the PortWatch frame-time log for results from older versions. |
| `scan --folder DIR` | Finds builds in a folder. `--launchers` finds the ones installed with AmericasLauncher. |
| `game [--folder DIR]` | Shows where the game is, or sets its folder. |
| `snapshot --runner DIR` | Copies the user's saves and settings for benchmarking. Close the game first. `--replace` updates an existing copy, `--saves DIR` sets the folder to copy from. |
| `shader-memory --folder DIR` | Shows the NVIDIA shader memory limit. `--set` raises it to 2 GB, `--reset` restores the driver default. Both trigger an admin prompt. |
| `modules [--check] [--folder DIR]` | Checks the module files, or shows what a run would set for a build. |
| `explore`, `savespot` | For [picking camera spots](#changing-camera-spots). |

Run `python bench.py <command> --help` for all options.

In the output of `detect`, `launch.how` says how vi-bench will start the build:

- `known`: the start-up is described in the build family's module.
- `recorded`: the build was started through its own launcher once and vi-bench repeats that.
- `missing`: the game folder wasn't found.

`needs` lists folders vi-bench couldn't find. For `game_folder`, run `bench.py game --folder DIR` once, which covers all builds. For `saves`, run `bench.py snapshot --saves DIR`.

Two environment variables change where things are stored: `VIBENCH_STATE` (by default `%LOCALAPPDATA%\vi-bench`) and `VIBENCH_SESSIONS` for results.

## Results

Results are in `m0\sessions` in the repository and in `Documents\vi-bench\results` for a release. Each session has its own folder, `<build folder>\<session>\`, with a subfolder per run.

If you compare different builds, each build gets its own result with the same session name. `with` in `summary.json` points to the others, and `run` lists them in `other_summaries`. Use `BUILD/SESSION` or `SESSION:VARIANT` to say which one you mean.

### Check these first

`summary.json` (schema `vi-bench.m0.bench/2`) is updated after every run, and `finished` is true once the session is complete. If a session ended early, the reason is in `halted`. Before you use any numbers, look at these fields for each run in `results[]`:

| Field | Meaning |
|---|---|
| `status` | Should be `done`. The others are listed under [Errors](#errors). |
| `capture.failed_checks` | Scene controls that didn't work. |
| `capture.lost_events` | Above 0, some frames may be missing. Repeat the run. |
| `invalid_scenes` | Scenes excluded from the results because the camera, clock, weather or movement was wrong. `<scene>.empty` means only the empty part was excluded. |
| `skipped_scenes` | Scenes without a saved camera spot. |
| `few_frames_scenes` | Scenes excluded because they had fewer than 10 frames. |
| `unsteady_scenes` | Frame times hadn't settled before measuring started. The scene still counts. |
| `standstills` | The game froze for 0.1 s or longer at least 10 times, usually because it was compiling shaders. Gives the count and the longest freeze in ms. Discard the run and repeat it. |
| `drift_pct` | How much the GPU time changed during a scene with a fixed camera. At 5% or more, the scene hadn't settled. |
| `other_gpu` | Other programs that used the GPU, with their share in percent. Close them and repeat the run. |
| `settings_problems` | Settings the build rejected, a wrong resolution, or generated frames. |
| `gpu_state` | GPU clock, temperature and power per phase. `hot_pct` is the share of time at the temperature limit. |
| `cpu_state` | CPU clock and load per phase. `limit_pct` below 100 means Windows is limiting the CPU's speed. `temp_c` is only there if HWiNFO is running and shows the CPU temperature in its gadget. |
| `setup` | Location, time and weather of each scene as reported by the game. |

A few fields apply to the whole session:

- `scenes_version`: results with different versions can't be compared.
- `clock_gap_pct`: the GPU clock difference between the fastest and slowest run. Above 2%, part of any fps difference comes from the clock.
- `variants[].shader_memory_mib`: should be 2048 for every build on an NVIDIA card.

`compare` warns about all three.

### Scenes and phases

Measurements are stored per phase, named `<scene>.<kind>`. The kinds `populated`, `drive` and `walk` are normal gameplay. `empty_slow` is the same view with traffic and people removed and time almost stopped.

| Scene | Description |
|---|---|
| `highway_interchange` | view of a busy interchange from above, also has `empty_slow` |
| `street_crowd` | busy street at eye level, used for the report's screenshot, also has `empty_slow` in the `long` set |
| `street_night_storm` | the same street at 23:00 in heavy rain |
| `city_walk` | the camera moves along that street at 3 m/s on a fixed path |
| `fast_drive` | fast drive on the outskirts without other traffic |
| `water`, `indoor_day`, `indoor_night` | fixed views |

### Metrics

`phases[]` has the average of all runs for each variant and phase. The spread between runs is in `<metric>_sd` and `<metric>_sd_pct`.

| Metric | Meaning |
|---|---|
| `fps_avg`, `fps_low1` | average fps and 1% low |
| `ft_mean`, `ft_p99` | average and 99th percentile frame time in ms |
| `gpu_mean`, `cpu_mean` | average GPU and CPU time per frame in ms |
| `hitches` | frames slower than 1.5 times the median, per minute |
| `stutters` | the same frames, counted per run |
| `big_hitches` | frames over 100 ms, per run |
| `longest_ms` | longest frame in any run |
| `draws` | draw calls per frame, if the build logs them. This describes the scene and says nothing about speed. |

`comparison[]` compares each variant with the baseline. `diff` is variant minus baseline, and `diff_pct` is null if the baseline is 0. The `verdict` is `better`, `worse`, `no_clear_difference`, `insufficient_runs`, or `not_judged` for `draws`. Verdicts are corrected for the number of comparisons, so you can get `no_clear_difference` even when the 95% confidence interval in `ci95` doesn't include 0. If the baseline is a different build, look in the result of the variant's build.

To judge GPU performance, start with `gpu_mean` in the `empty_slow` phases. They only vary by about 0.2 ms between runs. For stutters, look at `ft_p99` and `hitches` in `fast_drive` over several runs. Two or three runs are enough to confirm large differences. Smaller ones need more, and `hitches` needs at least 5.

### PortWatch report

`report.json` (schema `vi-bench.report/3`) contains everything the Lab's form asks for in `form`, and `form_url` opens the form. If there are several variants, the others are saved as `report-<variant>.json`. The numbers only cover normal gameplay, without the empty phases.

If `lab_ready` is false, the report shouldn't be submitted. `not_ready` gives the main reason in one word and `warnings` has the details. Always look at the screenshot, `portwatch-*.png`, to make sure it shows the game.

The optional frame-time log is `portwatch-log-*.csv`, and its path is in `frame_log.path`. It needs at least 60 seconds of gameplay, so quick runs don't have one. In that case `frame_log.reason` says so. A log can only be used for one report.

## Errors

| Exit code | Meaning |
|---|---|
| 0 | all runs finished |
| 1 | setup problem, see `reason` |
| 3 | some runs failed and the results come from the others, see `reason` or `halted` |
| 4 | no run finished |
| 9 | another benchmark, `explore`, `savespot`, `prepare` or `snapshot` is still running |

You also get exit code 1 if the build's game is already open, or if Windows doesn't allow the account to record frame times. For the second problem, `reason` contains a command that has to be run as administrator, followed by signing out and back in. Leave that to the user.

If you get a Python traceback, you've found a bug in vi-bench. Make sure the game is closed.

A failed run has one of these in `status`, both in `results[]` and in its own `run.json`:

| Status | What happened | Where to look |
|---|---|---|
| `game_exited` | The game crashed or closed before the scenes started. Retried automatically (`--retries`). | `game.log` |
| `game_hung` | The game stopped responding before the scenes started and was closed. Retried automatically. | `reason`, end of `game.log` |
| `world_timeout`, `agent_gave_up` | vi-bench didn't get past the menus. Retried automatically. | `game.log` and `agent.json`, where `pad: none` means there was no virtual controller |
| `never_began` | The scene script didn't start. | Lines with `vibench_m0:` in `vise.log`. If "started by vi-bench" is missing, VISE is too old or `vibench.asi` wasn't loaded. |
| `no_frames` | PresentMon didn't record anything for 20 s and the session was ended. Usually another program, such as a hardware monitor, is blocking it. | `ETW events were lost` in `presentmon.out`. Close the other program or restart the PC. |
| `script_error` | VISE stopped the scene script. | `vise.log` |
| `process_exited` | The game crashed or closed during the scenes. | end of `game.log` |
| `timeout`, `aborted` | The scenes took too long or were stopped in the game. | `vise.log` |
| `saves_touched` | The user's original saves changed during the run, so vi-bench closed the game and ended the session. Don't run this build again until you know why. | `reason` names the file |
| `stopped` | The user stopped the run or closed vi-bench. | |
| `capture_failed`, `no_frame_data` | Recording failed. | `capture.err`, `presentmon.out` |
| `error` | vi-bench itself failed during this run. The other runs continue. | `reason` |

## Adding support for a build

Everything vi-bench knows about builds is in JSON files in the `modules` folder next to `bench.py`. You don't need to change any code to add one.

| Folder | Contents |
|---|---|
| `modules/families/` | One file per build family, meaning builds that use the same environment variables. Describes how to recognise and start them and which settings they have. |
| `modules/builds/` | One file per build, named after its PortWatch Lab id. Contains whatever differs from the family, and if it's been tested. |
| `modules/launchers/` | One file per launcher that installs builds, with the places where it keeps them. |

A build without its own file still works if its family is known.

### Steps

1. Run `python bench.py detect --folder "<build>"`. If it recognises the family, skip to step 3.

2. Write a family file. You need the prefix of the build's environment variables, which you find by searching the runner's exe for `_DATA_DIR`. In `LARP_DATA_DIR`, for example, the prefix is `LARP`.

   Strings in the exe are often stored without a gap, so you may see things like `..._INILARP_DATA_DIR`. Look for a place where the name follows a space, quote or backtick. Don't rely on the build's documentation, because several builds describe variables from another family.

   Most builds are LarpCity forks, so you can usually extend `larp` and only add what's different.

   Two things have to be true, or vi-bench can't support the build:
   - The exe has a variable for the data folder. Without it, a run would use the player's real saves. **Stop here if there isn't one.**
   - The exe loads `xinput1_4.dll`, either as an import or by name, because that's how VISE gets into the game. For another DLL, see `vise_loader` below.

   If the build has two exes, one of them is probably a launcher. Make sure you're looking at the one `detect` reports as `exe`.

3. Run `python bench.py modules --folder "<build>"`. This shows the variables a run would set without starting the game. Fix anything listed under `not_read_by_this_exe` or `cannot_set`, in the family file if it affects the whole family and in the build file otherwise.

4. Run `python bench.py modules --check` and fix any problems it reports.

5. Ask the user, then run `prepare` and a quick test with `run --runner "<build>" --set quick --runs 1`. The `status` should be `done`, `settings_problems` should be empty and the screenshot should show the game world. If you get `saves_touched`, the data folder variable is wrong. Don't start the build again until that's fixed.

6. Do one run with `--set long`, then create the build file with `status`, `tested` and `version`.

7. Open a pull request with the new files. Refer to builds by name or Lab id and please don't link to their repositories.

### Family file

```json
{"schema": "vi-bench.family/1", "id": "kestrel", "extends": "larp", "title": "Kestrel-Next", "prefix": "KN",
 "settings": {"rt": {"values": {"on": {"{P}_RT": "1"}, "off": {"{P}_RT": "0"}}}}}
```

| Field | Meaning |
|---|---|
| `prefix` | Start of the variable names, including any underscores inside it (`MY_BUILD`). Other fields can use `{P}` for it. |
| `extends` | Family to inherit from. A setting, folder or log entry you define replaces the inherited one completely. `drop` and `keep` replace the whole list. |
| `folders` | Variables for the `data`, `game` and `cache` folders. `data` is required because it keeps runs away from the player's saves. A build only counts as part of the family if its exe contains this variable. |
| `launch` | How to start the build, see below. |
| `settings` | How to apply each setting, see below. |
| `frame_cap` | Highest frame rate the build allows, if there's a limit. |
| `drop` | Variables from a recorded launch that are never passed on. |
| `keep` | Endings of variables that are kept even when a run uses the build's defaults. |
| `log` | Patterns for the build's log, see below. |
| `runner_text` | A string that only appears in the runner. Use it if the launcher contains the same variables. |
| `vise_loader` | File name for VISE's loader if the build doesn't load `xinput1_4.dll` from its folder, for example `winmm.dll`. |
| `close_s` | Seconds to wait for the game to close by itself. The default is 10. |

**`launch`** is inherited entry by entry:

- `args`: command line for the runner. `{game}` is replaced with the path of the game's exe, whose name is in `game_exe`.
- `env`: additional variables. `{runner}` is the build's folder. A variable that uses it is only set if the path exists. Paths in `{runner}\vi-bench\` are the exception, because pointing a build at a missing file there stops it from loading the player's own settings. Variables that the exe doesn't contain are skipped.
- `pad`: how to press buttons in the menus. By default vi-bench uses SDL3 if the build has it, and switches to the keyboard if it hasn't found a controller after 45 s. Set `xinput` if the build loads SDL3 but only reads controllers through XInput, which you notice when the agent presses buttons and the menu doesn't react. Set `keyboard` if the build doesn't accept a virtual controller at all. The agent then presses Space, and after ten tries Shift and Enter as well. That only works while the game window is in front.
- `game`, `saves`: folders where the game and the saves might be. An entry can also be `{"file", "key"}` to read the path from a settings file. Without `key`, the first line of the file is used. `{local}` and `{roaming}` are the AppData folders. vi-bench searches the places from all families for every build.

**`settings`** says how to apply what vi-bench asks for. Use `env` with `{value}` as a placeholder, or `values` with one entry for each possible value.

| Setting | Values |
|---|---|
| `output` | `3840x2160` |
| `upscaling` | `quality` |
| `upscaler` | `dlss`, `fsr`, `xess` |
| `frame_generation`, `hdr` | `off` |
| `overlay` | `on` (a small fps display) |
| `frame_rate` | `max` |
| `rt` | `on`, `off` |

Leave out settings the family doesn't have. If the parent family has them, set them to `null`. You can also set a single value to `null`, for example `off` for `rt` if ray tracing is always on. Use `{}` if the build already does the right thing without a variable. A build with missing settings still runs, but its report isn't `lab_ready` and says why.

**`log`** contains patterns with named groups. All of them are optional.

| Pattern | Groups | Used for |
|---|---|---|
| `compiling` | `dropped`, `making` | waiting until shaders are compiled |
| `draws` | `time` (UTC), `draws` | draw calls per frame |
| `refused` | `var`, `value` | settings the build rejected |
| `render` | `render`, `output` | the resolutions that were really used |

### Build file

```json
{"schema": "vi-bench.build/1", "id": "minixs", "family": "larp", "status": "works", "tested": "2026-12-14", "version": "v2.2.1", "note": "..."}
```

- `status` is `works` after a complete `long` run, `partial` if it runs with problems, `untested`, or `unsupported`. Explain `partial` and `unsupported` in `note`.
- `exe` is the runner's file name, if there are several candidates.
- `settings` overrides the family's settings and has the same format.
- `timeouts` can contain `world_s` and `compile_s` for builds that take unusually long to compile shaders.

### Launcher file

Use `modules/launchers/americaslauncher.json` as an example. vi-bench only ever reads a launcher's files.

- `{home}` is `%LOCALAPPDATA%`. For a portable copy, it's the folder named in `portable`.
- `config` is the launcher's settings file. If it doesn't exist, the launcher is ignored.
- `game`, `builds` and `saves` are lists of places to look. `key` is a setting that contains a folder, an exe or a list of them, and `else` is the folder to use if that setting is empty. `sub` is a subfolder, where `\*` at the end means every folder inside it. `depth` limits how deep to search for the runner. `lab` is the Lab id, if that place always holds the same build.
- `release` is the name of the info file the launcher saves with each build, and the keys for the version and download address in it.

## Changing camera spots

Camera spots are shared by all builds. They're stored in `spots.json` in the state folder and copied into a build before each run. If one is missing, vi-bench takes it from `default_spots.json`. It never overwrites a saved spot.

You need the user for this:

1. `python bench.py explore --runner "<build>"` starts the game with a copy of the saves and leaves it open.
2. The user goes to the new spot and points the camera at what should be measured. For `fastroad`, they have to stand on the road facing the direction of travel, with noclip off.
3. `python bench.py savespot KIND --runner "<build>"` saves it. `KIND` is `busyadd --label <word>`, `boat`, `indoor` or `fastroad`. Busy views are numbered, with 2 for the interchange and 3 for the street.
4. Close the game and delete the `explore-*` folder in `%LOCALAPPDATA%\vi-bench\run-data`.
