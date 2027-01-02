fn main() {
    for f in ["guard.c", "panel.cpp", "panel_test.cpp"] {
        println!("cargo:rerun-if-changed=src/{f}");
    }
    cc::Build::new().file("src/guard.c").compile("vibench_guard");
    // the second is for the tests alone: the linker leaves out what nothing calls
    cc::Build::new().cpp(true).std("c++17").file("src/panel.cpp").file("src/panel_test.cpp").compile("vibench_panel");
    for library in ["user32", "gdi32", "dxguid"] {
        println!("cargo:rustc-link-lib={library}");
    }
    // As `xinput1_4.dll` this library stands in for Windows' own: the same names at the same numbers.
    for (name, at) in [
        ("XInputGetState", 2), ("XInputSetState", 3), ("XInputGetCapabilities", 4), ("XInputEnable", 5),
        ("XInputGetBatteryInformation", 7), ("XInputGetKeystroke", 8), ("XInputGetAudioDeviceIds", 10),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{at}");
    }
    for (name, at) in [("XInputGetStateEx", 100), ("XInputWaitForGuideButton", 101), ("XInputCancelGuideButtonWait", 102),
                       ("XInputPowerOffController", 103), ("XInputGetBaseBusInformation", 104), ("XInputGetCapabilitiesEx", 108)] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{at},NONAME");
    }
}
