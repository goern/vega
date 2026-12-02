//! Paused machines: saved in hc but switched off for a while (a host that is
//! powered down). `$XDG_CONFIG_HOME/vega/paused-machines` holds one machine
//! name per line; `#` starts a comment. Per host, like the hc machine list.
//! A paused machine is listed with `enabled: false`, remote hc calls to it fail
//! with `machine_paused`, and the app mods neither read it nor start vegad there.
use crate::Failure;
use std::path::PathBuf;

fn file() -> Option<PathBuf> {
    crate::platform::config_home().map(|c| c.join("vega").join("paused-machines"))
}

fn parse(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let name = line.split('#').next().unwrap_or("").trim();
        if !name.is_empty() && !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// The paused machine names; none when the file is missing or unreadable.
pub fn list() -> Vec<String> {
    file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| parse(&t))
        .unwrap_or_default()
}

pub fn is_paused(machine: &str) -> bool {
    list().iter().any(|n| n == machine)
}

/// Pauses or unpauses `machine`; returns whether the file changed.
pub fn set(machine: &str, paused: bool) -> Result<bool, Failure> {
    let path = file()
        .ok_or_else(|| Failure::new("no_home", "cannot find the config directory", "set HOME"))?;
    let mut names = list();
    let had = names.iter().any(|n| n == machine);
    if had == paused {
        return Ok(false);
    }
    if paused {
        names.push(machine.to_string());
    } else {
        names.retain(|n| n != machine);
    }
    let io = |e: std::io::Error| {
        Failure::new(
            "write_failed",
            format!("{}: {e}", path.display()),
            "check the directory permissions",
        )
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let body: String = names.iter().map(|n| format!("{n}\n")).collect();
    std::fs::write(&path, body).map_err(io)?;
    Ok(true)
}

/// Fails with `machine_paused` for a paused machine.
pub fn check(machine: &str) -> Result<(), Failure> {
    if is_paused(machine) {
        return Err(Failure::new(
            "machine_paused",
            format!("machine {machine} is paused"),
            &format!("run `vega deploy unpause {machine}` when it is back"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_skips_comments_blanks_and_duplicates() {
        assert_eq!(
            parse("io\n# off\n\n io-win # later\nio\n"),
            ["io", "io-win"]
        );
    }

    #[test]
    fn set_toggles_and_reports_changes() {
        // nextest runs each test in its own process: the env change stays here.
        let root = tempfile::tempdir().unwrap();
        let old = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", root.path());
        assert!(!is_paused("io"));
        assert!(set("io", true).unwrap());
        assert!(!set("io", true).unwrap());
        assert!(is_paused("io"));
        assert_eq!(check("io").unwrap_err().code, "machine_paused");
        assert!(check("ganymede").is_ok());
        assert!(set("io", false).unwrap());
        assert!(list().is_empty());
        match old {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
    }
}
