use super::*;

fn touch_exe(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if cfg!(windows) {
        std::fs::write(path, "").unwrap();
    } else {
        omgui_exec::exec::write_executable(path, "#!/bin/sh\n").unwrap();
    }
}

#[test]
fn discovery_ranks_path_over_playwright_and_newest_first() {
    let tmp = tempfile::tempdir().unwrap();
    let (bin, home) = (tmp.path().join("bin"), tmp.path().join("home"));
    let cache = home.join(if cfg!(target_os = "macos") { "Library/Caches/ms-playwright" } else { ".cache/ms-playwright" });
    let shell = cache.join("chromium_headless_shell-1300").join(PLAYWRIGHT[1][0]);
    let revisions = ["chromium-1200", "chromium-900"].map(|dir| cache.join(dir).join(PLAYWRIGHT[0][0]));
    revisions.iter().chain([&shell]).for_each(|exe| touch_exe(exe));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("chrome"), "not executable").unwrap();
    let ours = |headed| {
        let found = chrome_candidates(Some(bin.as_os_str()), Some(&home), headed);
        found.into_iter().filter(|p| p.starts_with(tmp.path())).collect::<Vec<_>>()
    };
    assert_eq!(ours(false), [&revisions[..], std::slice::from_ref(&shell)].concat());
    assert!(!ours(true).contains(&shell), "headed discovery skips the headless shell");
    #[cfg(target_os = "macos")]
    {
        let bundles = ["Google Chrome", "Chromium", "Microsoft Edge", "Brave Browser"]
            .map(|name| home.join(format!("Applications/{name}.app/Contents/MacOS/{name}")));
        bundles.iter().for_each(|exe| touch_exe(exe));
        assert_eq!(ours(false)[..bundles.len()], bundles, "installed apps come before Playwright's browsers");
        assert_eq!(ours(true), [&bundles[..], &revisions[..]].concat());
    }
    let on_path = bin.join(if cfg!(windows) { "chromium.exe" } else { "chromium" });
    touch_exe(&on_path);
    assert_eq!(find_chrome(Some(bin.as_os_str()), Some(&home), false), Some(on_path));
    #[cfg(target_os = "linux")]
    {
        assert_eq!(find_xvfb(Some(bin.as_os_str())), None);
        touch_exe(&bin.join("Xvfb"));
        assert_eq!(find_xvfb(Some(bin.as_os_str())), Some(bin.join("Xvfb")));
    }
}
