//! What the sign-in window lacks on this computer (xrnzic's own). `limusic-login` needs WebKitGTK,
//! which the app itself does without; with it missing the loader ends the helper with 127 and the
//! listener saw nothing of why.

/// The loader's exit code when a library is missing; none of the helper's own.
pub const LOADER: i32 = 127;

/// A library the sign-in window can't start without.
#[derive(Clone, Debug, PartialEq)]
pub struct Needs {
    pub library: String,
    /// This distribution's package for it and the command that installs it, when known.
    pub package: Option<(&'static str, String)>,
}

impl Needs {
    /// What to call it: the package, or the bare library.
    pub fn name(&self) -> &str {
        self.package.as_ref().map_or(&self.library, |(name, _)| name)
    }
}

/// The first library the helper lacks, `None` when it has them all (or there is no helper). The
/// loader is asked to list them (`ldd`'s way): the helper itself does not run.
#[cfg(target_os = "linux")]
pub fn find() -> Option<Needs> {
    let helper = std::env::current_exe().ok()?.with_file_name("limusic-login");
    find_in(&helper)
}

#[cfg(not(target_os = "linux"))]
pub fn find() -> Option<Needs> {
    None
}

#[cfg(target_os = "linux")]
fn find_in(program: &std::path::Path) -> Option<Needs> {
    let out = std::process::Command::new(program)
        .env("LD_TRACE_LOADED_OBJECTS", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let library = missing(&String::from_utf8_lossy(&out.stdout))?;
    let release = ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let package = package(&release, std::path::Path::new("/run/ostree-booted").exists(), &library);
    Some(Needs { library, package })
}

/// The missing one in the loader's list. WebKit's own, before anything it would bring along.
fn missing(list: &str) -> Option<String> {
    let mut gone = list
        .lines()
        .filter_map(|l| l.trim().strip_suffix("=> not found"))
        .map(|l| l.trim().to_owned());
    let first = gone.next()?;
    let webkit = |l: &String| l.starts_with("libwebkit2gtk");
    Some(if webkit(&first) { first } else { gone.find(webkit).unwrap_or(first) })
}

fn package(os_release: &str, ostree: bool, library: &str) -> Option<(&'static str, String)> {
    if !library.starts_with("libwebkit2gtk-4.1") && !library.starts_with("libjavascriptcoregtk-4.1")
    {
        return None;
    }
    let ids: Vec<&str> = os_release
        .lines()
        .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
        .flat_map(|v| v.trim_matches(['"', '\'']).split_whitespace())
        .collect();
    let is = |names: &[&str]| ids.iter().any(|id| names.contains(id));
    let (name, install) = if is(&["arch"]) {
        ("webkit2gtk-4.1", "sudo pacman -S")
    } else if is(&["debian", "ubuntu"]) {
        ("libwebkit2gtk-4.1-0", "sudo apt install")
    } else if is(&["fedora", "rhel"]) {
        let install = if ostree { "rpm-ostree install --apply-live" } else { "sudo dnf install" };
        ("webkit2gtk4.1", install)
    } else if ids.iter().any(|id| id.contains("suse")) {
        ("libwebkit2gtk-4_1-0", "sudo zypper install")
    } else {
        return None;
    };
    Some((name, format!("{install} {name}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\tlinux-vdso.so.1 (0x00007ffc)\n\
        \tlibjavascriptcoregtk-4.1.so.0 => not found\n\
        \tlibwebkit2gtk-4.1.so.0 => not found\n\
        \tlibc.so.6 => /usr/lib/libc.so.6 (0x00007f00)\n";

    #[test]
    fn the_loaders_list_names_the_missing_library() {
        assert_eq!(missing(LIST).as_deref(), Some("libwebkit2gtk-4.1.so.0"));
        assert_eq!(missing("\tlibfoo.so.1 => not found\n").as_deref(), Some("libfoo.so.1"));
        assert_eq!(missing("\tlibc.so.6 => /usr/lib/libc.so.6 (0x00)\n"), None);
    }

    #[test]
    fn each_distribution_gets_its_own_package() {
        let lib = "libwebkit2gtk-4.1.so.0";
        let line = |os: &str| package(os, false, lib).map(|p| p.1);
        let arch = Some("sudo pacman -S webkit2gtk-4.1".to_owned());
        assert_eq!(line("NAME=\"Arch Linux\"\nID=arch\n"), arch);
        assert_eq!(line("ID=omarchy\nID_LIKE=arch\n"), arch);
        assert_eq!(
            line("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n").as_deref(),
            Some("sudo apt install libwebkit2gtk-4.1-0")
        );
        assert_eq!(line("ID=fedora\n").as_deref(), Some("sudo dnf install webkit2gtk4.1"));
        assert_eq!(line("ID=nixos\n"), None);
        let other = Needs {
            library: "libfoo.so.1".into(),
            package: package("ID=arch", false, "libfoo.so.1"),
        };
        assert_eq!(other.name(), "libfoo.so.1", "no guess at a package");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_with_all_its_libraries_needs_nothing() {
        // Listed, not run: this very test program would otherwise start all over again.
        assert_eq!(find_in(&std::env::current_exe().unwrap()), None);
    }
}
