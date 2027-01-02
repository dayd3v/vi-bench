# vi-bench

vi-bench benchmarks Xbox Series X/S translation layers on PC. You tick the builds you want to test and press Start. It launches the game, clicks through the menus, plays the same eight scenes every time, records the frame times and closes the game again. A full run takes about 7 minutes per build and you don't have to touch anything.

![The Results page of vi-bench with the average fps, 1% low, stutters and memory of one build, and the fps of every scene](docs/images/launcher.png)

I use it to compare builds on my own PC, and those [results](#results) are below.

vi-bench doesn't include the game or any builds, and it isn't affiliated with Microsoft, any game publisher or the people who make the builds.

## Getting started

You need Windows 11 and the game already running on your PC with one of the [supported builds](#supported-builds). You don't need a save: vi-bench plays on its own. Windows 10 will probably work, but I haven't tried it.

1. Download the zip from [Releases](https://github.com/dayd3v/vi-bench/releases), unpack it into a folder of your own (not `Program Files`) and start `vi-bench.exe`. Windows may show a warning because the program isn't signed.
2. Click **Add builds** and pick the folder of a build, or a folder with several builds in it. If you use AmericasLauncher, its builds are already in the list.
3. Close your browser, videos and anything else that uses the GPU.
4. Tick the builds, choose a run and click **Start**. For a new build, vi-bench asks before it adds the [files it needs](#files-added-to-a-build). Leave the mouse and keyboard alone until the game has closed.

| Run | What it plays | Time per build |
|---|---|---|
| Quick check | one busy street | 2 min |
| Medium run | five scenes | 5.5 min |
| Benchmark | all eight scenes | 7 min |
| Synthetic run | four scenes built out at sea | 9 min |

The synthetic run builds its own scenes from nothing: a drive along a road that keeps loading, a crowd, lights and glass at night, and explosions. Everything stands and happens at the same place and time in every run, so it compares builds under a heavy load that the city can't repeat exactly. It says little about how the game itself plays, so it isn't part of the PortWatch report. It doesn't run on a build that has VISE older than 1.0.

Runs use the settings PortWatch asks for, which are 4K upscaled from 1440p with ray tracing on and no frame generation. So that the results of different builds and PCs compare, vi-bench also uses DLSS preset K, which NVIDIA recommends for this resolution scale on every RTX card, and turns off sharpening, Reflex, depth of field and vignette where a build lets it. If you'd rather test with a build's own settings, choose **My own** under Settings.

The first start of a build takes longer because it has to compile its shaders. Expect anything from a few minutes to an hour.

If you test several builds, they take turns, and vi-bench tells you whether the difference between them is bigger than the noise. It needs at least two runs of each build for that. Two is the default. Use three or five if you're after differences below about 4%.

Results are saved in the `results` folder next to `vi-bench.exe`. After a Benchmark you also get a screenshot, a frame-time log and all the values for a [PortWatch Lab](https://portwatch-vi.xyz/lab/) report. vi-bench doesn't submit anything. The only thing it downloads is PortWatch's public build list, so it can recognise your builds.

### AmericasLauncher

vi-bench finds the builds and game folder of an installed AmericasLauncher and doesn't change its settings. For the portable version, add AmericasLauncher's own folder once with **Add builds**. If a build gets updated, you may have to click **Prepare** again.

## Results

I measured eleven builds on the same PC on 29 December 2026, at 4K with DLSS Quality (1440p internal) and ray tracing on.

> [!IMPORTANT]
> These numbers only apply to NVIDIA cards on Windows. Most builds are optimised for either NVIDIA or AMD, so the order can look completely different on an AMD card or on Linux. If you want a build that runs well on your PC, the safest bet is one whose creator has similar hardware to yours.

Is a build missing, or is there a newer version you'd like to see compared? [Open an issue](https://github.com/dayd3v/vi-bench/issues/new) with the name and version of the build, and I'll try to add it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="results/2026-12-29/fps-dark.svg">
  <img alt="Bar chart of average fps and 1% low for eleven builds. Tequila leads with 41.8 fps, Kestrel-Next is last with 22.5." src="results/2026-12-29/fps-light.svg" width="920">
</picture>

Tequila is the fastest build at 41.8 fps. Suspect Native and Darner follow at about 40.5 and are tied. The gap from first to ninth place is only 7 fps, then there's a clear drop to DarlingLucia and Kestrel-Next.

The builds with the highest average don't have the best 1% lows. larp-more-better comes out on top there with 31.8 fps, and VCRR and Coroq keep up with the three fastest builds even though their average is 5 to 7 fps lower.

All of them are limited by the GPU. The average frame takes at most 0.6 ms longer than the GPU needs for it.

### By scene

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="results/2026-12-29/scenes-dark.svg">
  <img alt="Heatmap of average fps for eleven builds in ten measurements. Tequila is fastest in eight of them." src="results/2026-12-29/scenes-light.svg" width="920">
</picture>

Tequila is ahead in all seven columns on the left, which are the ones that repeat well. The three on the right have crowds that turn out a little different every time, so small differences there don't mean much. Tequila itself scored anywhere from 39.2 to 42.4 fps on the crowded street that day.

The fast drive is the slowest scene for every build. In the two "empty" columns, traffic and people are removed from the view.

### Smoothness

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="results/2026-12-29/smoothness-dark.svg">
  <img alt="Average and 99th percentile frame time and stutters a minute for eleven builds. VCRR, Coroq and larp-more-better stutter least, DarlingLucia most." src="results/2026-12-29/smoothness-light.svg" width="920">
</picture>

A stutter is a frame that takes more than 1.5 times as long as the median frame. VCRR, Coroq and larp-more-better have about one a minute or less than that. Tequila and Suspect Native are faster but get 5 to 8, and DarlingLucia gets 15.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="results/2026-12-29/fast-drive-dark.svg">
  <img alt="Frame time of every frame in the fast drive, one small chart per build. Most builds have a spike at about 24 seconds." src="results/2026-12-29/fast-drive-light.svg" width="920">
</picture>

Most builds stutter at the same point of the drive, about 24 seconds in, so that spike has more to do with the game than with the build. Kestrel-Next froze for 1.3 seconds near the end of this run.

### How reliable is this?

Every build is shown with one run. I ran Tequila three times that day, and larp-more-better and VODKA twice. Their average fps never moved by more than 0.15, so a gap of more than half an fps is very likely real. I wouldn't rank builds that are closer than that, which applies to Suspect Native and Darner, larp-more-better and VODKA, and VCRR and Coroq.

1% lows moved by up to 1.3 fps and stutters by about 2 a minute between runs of the same build.

### Test system

| | |
|---|---|
| GPU | NVIDIA GeForce RTX 3090 24 GB at the stock 350 W limit, driver 621.47 |
| CPU | AMD Ryzen 9 5950X |
| RAM | 64 GB DDR4-3600 (2 x 32 GB) |
| Mainboard | Gigabyte X570 I AORUS PRO WIFI |
| Storage | NVMe SSD |
| Cooling | CPU and GPU in one water loop, fans and pump at 100% |
| OS | Windows 11 Pro, build 26300, Balanced power plan, hardware-accelerated GPU scheduling on |

The builds ran back to back with one five-minute break, and every build had compiled its shaders before. The GPU averaged 62 to 68 °C depending on the build. Scaling all results to the same GPU clock doesn't change the order.

They all used DLSS preset K and 2 GB of shader memory, without frame generation or HDR. I turned off sharpening, Reflex, depth of field and vignette in every build that lets you.

The average covers ten measurements from eight scenes, including the two empty ones. PortWatch and the vi-bench window leave the empty ones out, so their numbers for the same run are lower. Tequila's 41.8 fps are 39.8 there.

### All numbers

<details>
<summary>Overall</summary>

| Build | Average fps | 1% low | 99% of frames under | Average GPU time | Stutters a minute | Frames over 100 ms |
|---|---|---|---|---|---|---|
| Tequila 0.8.1, native version | 41.8 | 28.4 | 29.2 ms | 23.8 ms | 5.5 | 1 |
| Suspect Native 3.0.1 | 40.6 | 28.3 | 32.9 ms | 24.6 ms | 7.5 | 0 |
| Darner 2026.12.26.01 | 40.5 | 29.7 | 31.8 ms | 24.7 ms | 3.2 | 0 |
| VIctory Bogdy NVIDIA 1.1.0 | 39.6 | 27.9 | 33.2 ms | 25.2 ms | 6.5 | 0 |
| larp-more-better 0.9.1 | 38.7 | 31.8 | 30.5 ms | 25.8 ms | 1.3 | 0 |
| VODKA 0.9.1 | 38.2 | 30.0 | 31.4 ms | 26.2 ms | 2.9 | 1 |
| Suspect Classic 3.0.0 | 36.7 | 28.7 | 32.7 ms | 26.9 ms | 4.5 | 0 |
| VCRR 0.6.1 | 35.3 | 30.2 | 32.1 ms | 28.2 ms | 0.6 | 0 |
| Coroq 1.5.1 | 34.8 | 30.2 | 32.1 ms | 28.9 ms | 1.0 | 0 |
| DarlingLucia 2.5.7 | 29.4 | 19.0 | 41.2 ms | 34.2 ms | 15.2 | 1 |
| Kestrel-Next 0.40.0, Classic version | 22.5 | 15.4 | 55.8 ms | 44.3 ms | 5.2 | 2 |
</details>

<details>
<summary>Average fps per scene</summary>

| Build | Fast drive | Interchange | Water | Indoor, day | Indoor, night | Crowded street, empty | Interchange, empty | Crowded street | Storm at night | City walk |
|---|---|---|---|---|---|---|---|---|---|---|
| Tequila 0.8.1, native version | 36.4 | 39.9 | 45.6 | 42.5 | 41.6 | 52.0 | 42.7 | 39.2 | 39.3 | 38.8 |
| Suspect Native 3.0.1 | 35.3 | 38.8 | 45.1 | 40.9 | 39.3 | 50.2 | 41.1 | 38.5 | 37.7 | 39.2 |
| Darner 2026.12.26.01 | 34.9 | 38.4 | 45.1 | 40.8 | 39.1 | 50.0 | 41.3 | 39.1 | 39.1 | 37.3 |
| VIctory Bogdy NVIDIA 1.1.0 | 34.3 | 38.2 | 44.5 | 40.2 | 38.5 | 48.2 | 40.6 | 37.6 | 37.2 | 36.7 |
| larp-more-better 0.9.1 | 33.0 | 35.8 | 42.0 | 40.4 | 39.4 | 47.0 | 39.1 | 40.7 | 35.7 | 33.5 |
| VODKA 0.9.1 | 32.1 | 36.3 | 43.7 | 39.8 | 38.8 | 48.2 | 39.4 | 34.6 | 33.8 | 35.3 |
| Suspect Classic 3.0.0 | 31.9 | 32.2 | 41.0 | 37.3 | 36.3 | 45.0 | 37.1 | 35.7 | 35.1 | 35.1 |
| VCRR 0.6.1 | 30.4 | 33.2 | 40.8 | 36.8 | 35.4 | 40.2 | 35.2 | 34.1 | 34.1 | 32.3 |
| Coroq 1.5.1 | 30.0 | 33.0 | 37.5 | 35.0 | 34.2 | 43.2 | 35.4 | 33.4 | 32.3 | 34.1 |
| DarlingLucia 2.5.7 | 25.6 | 28.0 | 31.4 | 29.9 | 29.0 | 36.9 | 29.9 | 29.0 | 27.2 | 27.2 |
| Kestrel-Next 0.40.0, Classic version | 18.8 | 21.0 | 24.7 | 23.1 | 22.8 | 28.5 | 23.4 | 21.5 | 21.9 | 19.8 |
</details>

<details>
<summary>Temperatures, clocks and power during the runs</summary>

| Build | GPU temperature | GPU clock | GPU power | CPU temperature | CPU clock |
|---|---|---|---|---|---|
| Tequila | 65 °C | 1,903 MHz | 332 W | 56 °C | 3,789 MHz |
| Suspect Native | 68 °C | 1,894 MHz | 336 W | 57 °C | 3,694 MHz |
| Darner | 67 °C | 1,900 MHz | 340 W | 56 °C | 3,707 MHz |
| VIctory Bogdy NVIDIA | 67 °C | 1,895 MHz | 332 W | 56 °C | 3,646 MHz |
| larp-more-better | 66 °C | 1,898 MHz | 336 W | 54 °C | 3,684 MHz |
| VODKA | 65 °C | 1,911 MHz | 329 W | 53 °C | 3,555 MHz |
| Suspect Classic | 62 °C | 1,915 MHz | 329 W | 51 °C | 3,769 MHz |
| VCRR | 66 °C | 1,909 MHz | 330 W | 54 °C | 3,636 MHz |
| Coroq | 64 °C | 1,916 MHz | 329 W | 54 °C | 3,603 MHz |
| DarlingLucia | 66 °C | 1,927 MHz | 328 W | 56 °C | 3,730 MHz |
| Kestrel-Next | 63 °C | 1,935 MHz | 310 W | 56 °C | 3,711 MHz |
</details>

[results.json](results/2026-12-29/results.json) also has the 1% low and GPU time of every scene.

## Supported builds

I've done full runs with these:

| Build | Notes |
|---|---|
| Coroq 1.5.1 | |
| DarlingLucia 2.5.7 | needs [DLSS files](#dlss-files), first start takes about 25 min |
| Darner 2026.12.26.01 | |
| Kelvaroq 0.3.1-test.46 | |
| Kestrel-Next 0.40.0 | Classic version only, first start takes 25 min or more |
| larp-more-better 0.9.1 | |
| MiniXS 2.2.1 | needs [DLSS files](#dlss-files) |
| ReVIve dev-2026.12.14 | seems to be capped at 30 fps |
| smoothlarp 1.2.4.1 | |
| Suspect Classic 3.0.0 | first start takes 15 min or more |
| Suspect Native 3.0.1 | compiles shaders while playing the first time, so ignore the first result |
| Tequila 0.8.1 | needs [DLSS files](#dlss-files), first start of the native version takes 20 min or more |
| VCRR 0.6.1 | |
| VIctory Bogdy NVIDIA 1.1.0 | first start takes 15 min or more |
| VIctory Bogdy 2.4.0 | needs [DLSS files](#dlss-files), sometimes crashes at startup |
| VODKA 0.9.1 | |
| Vodka Continued 1.1.2 | crashed once at startup |

If a build crashes while starting, vi-bench tries again by itself.

<details>
<summary>54 more builds that should work but haven't been tested</summary>

bandaid, battlemage-unified, Bizarelli-tunga-automoveis-BTA6, BLACK-TEA, clancy-larp, ctavi, dagorhir, delphinium, Flint-VI, funk-larp, godfather, goldkuste, JHX, JLVI, Kestrel, kilo-nvidia, LA-Port, larp-donpollo, larp-nomesh-patch, LarpCity, Larxing, Legend, Legion, LimberDev-main, liveleek, LokesAMD, Luffy, mandy, miamiVice, Morfin, Neseed, Omega-VI, Palmline, polka, project-mare, Scarlett16, SHADDER, VDL-FSR, Velo, VI.CE, VICE-CORE, ViceCore, victory-rx580, VIctory-SandBar, vigilante, vilocity, VINEWOOD, VIvid-8GB, VIvidia, vodka-rdna, vodka-ultra, vodka-x, Vodka_AMD, yotikz.

I set these up by looking at their release files. Some will need fixes.
</details>

Other LarpCity forks have a good chance of working as well. port-gellhorn, sludgemu and the sixmoon builds don't work with vi-bench.

### DLSS files

Some builds don't ship with DLSS. If you have an NVIDIA card, create a folder called `dlss` next to the build's exe and put `nvngx_dlss.dll` and `nvngx_dlssd.dll` in it. You can copy them from another build.

## What vi-bench changes on your PC

### Saves

vi-bench always plays on a save of its own, so every PC starts from the same point and yours is never used. In case a build ignores that, vi-bench checks your saves every 5 seconds while the game is running and closes the game if they change.

### Its own folder

vi-bench keeps everything in the folder you unpacked:

| | |
|---|---|
| `vi-bench.exe` | the program |
| `results\` | your results |
| `data\` | what the program needs. Your settings are in `data\user`, so don't pass this folder on. |

You can move the folder to another place or drive at any time. To update, unpack the new version over the old one. Your results and settings stay.

Version 1.0.0 kept its files elsewhere. If you used it, unpack the new version into a new folder, add your builds again and move your results from `Documents\vi-bench\results` into `results`. Then you can delete the old folder, `Documents\vi-bench` and `%LOCALAPPDATA%\vi-bench`.

### Files added to a build

Before a build's first run, or when you click **Prepare**, vi-bench puts these files next to its exe:

| Files | Purpose |
|---|---|
| `xinput1_4.dll` (`winmm.dll` for Suspect Native), `scripts\vibench_m0.luau`, `scripts\.data\vibench_m0.json`, `vi-bench.log` | the benchmark itself. If the build has the script extender VISE, vi-bench uses that and adds `plugins\vibench.asi` and `scripts\vibench\` instead of the DLL and the log. |
| `vi-bench\` | launch settings and, for some builds, compiled shaders. It contains folder paths and your Windows user name, so don't share it. |

To undo this, close the game, click **…** next to the build and choose **Remove vi-bench's files**. Version 1.0.0 also installed VISE. vi-bench can't tell that from one you installed, so it stays. If you don't need it, delete `xinput1_4.dll` (`winmm.dll` for Suspect Native), `vise_core.dll`, `ViceHook.dll`, `vise-bundle.json`, `vise.ini`, `plugins\vise-luau.asi` and `profiles\` yourself. To remove vi-bench completely, delete its folder.

### Admin rights

vi-bench runs without them. Before the first run of a build, Windows may ask once, for one or both of these. You can say no to it and the run still starts.

**Recording frame times.** Windows only lets members of its group "Performance Log Users" do that, so vi-bench adds your account to it if it isn't in there. This counts once you've signed out of Windows and back in. Until then, or if you say no, vi-bench counts the frames inside the game. You get the same fps numbers, but no GPU times and no frame-time log. If you say no, it won't ask for this again. To leave the group, open PowerShell as administrator and run `Remove-LocalGroupMember -SID S-1-5-32-559 -Member $env:USERNAME`.

**NVIDIA shader memory.** By default the NVIDIA driver gives a program less shader memory than these builds need, and they can crash because of it. Most builds raise the limit in their own launcher, which vi-bench skips. It sets the limit to 2 GB for each build instead, and Windows asks for admin rights when it does. You can say no and the run will still start.

The setting stays after the run. To reset it, open a terminal in vi-bench's `data` folder and run:

```
python\python.exe bench.py shader-memory --folder "<build folder>" --reset
```

## Troubleshooting

**The result has no GPU times**: PresentMon couldn't record, so the frames were counted inside the game. If you've just allowed vi-bench to record, sign out of Windows and back in. Otherwise another program, such as a hardware monitor, is blocking PresentMon: close it or restart the PC.

**The game crashes with `0x887A0005`**: on an NVIDIA card, run it again and accept the admin prompt for the shader memory.

**The result has no screenshot**: another window was probably covering the game.

**Your antivirus complains**: vi-bench loads a script extender into the game, and some scanners don't like that. The full source code is in this repo if you want to check it or build it yourself.

For anything else, open an issue with the build and its version, your GPU, and the `summary.json` from the result folder. That file can contain folder paths, so have a look at it before you upload it.

## Limitations

- It only runs on Windows for now. Linux support is planned.
- I've only tested it on an NVIDIA card. AMD and Intel are supported in theory.
- Frame generation and HDR desktops are untested.
- Ray tracing can't be turned off in some builds.

## Command line

Everything in the app can also be done from the command line, with JSON output. [AGENTS.md](AGENTS.md) has the commands and explains the result files. It's written for coding agents but works just as well as a manual.

## Contributing

To add a build you write a small JSON file and do two test runs. [AGENTS.md](AGENTS.md#adding-support-for-a-build) explains how. Pull requests are welcome, and so are reports from AMD and Intel users.

## Credits

What vi-bench knows about the game's scripts comes from [VISE](https://github.com/letilav0/VISE) by letilav0. It also uses Intel's PresentMon, Python and egui. The licences are listed in [third_party/CREDITS.txt](third_party/CREDITS.txt).

vi-bench itself is released under the [MIT licence](LICENSE).
