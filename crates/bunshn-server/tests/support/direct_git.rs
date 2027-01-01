//! On Windows the `git.exe` on `PATH` (in `Git\cmd`, or `Git\bin` on CI) is a launcher that
//! starts the real one, a second process for each of the tests' tens of thousands of calls. Put the
//! real one's folder first, for the tests and the server they run.

#[cfg(windows)]
extern "C" fn prefer_direct_git() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let dirs: Vec<_> = std::env::split_paths(&path).collect();
    let found = dirs.iter().find(|d| d.join("git.exe").is_file());
    let Some(root) = found
        .filter(|d| d.ends_with("cmd") || d.ends_with("bin"))
        .and_then(|d| d.parent())
    else {
        return;
    };
    let real = ["ucrt64", "mingw64", "clangarm64"]
        .iter()
        .map(|arch| root.join(arch).join("bin"))
        .find(|d| d.join("git.exe").is_file());
    let Some(real) = real else { return };
    if let Ok(path) = std::env::join_paths([real].into_iter().chain(dirs)) {
        // SAFETY: this runs before `main`, so no other thread reads the environment.
        unsafe { std::env::set_var("PATH", path) };
    }
}

/// The C runtime calls what is in this section before `main`.
#[cfg(windows)]
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static BEFORE_MAIN: extern "C" fn() = prefer_direct_git;
