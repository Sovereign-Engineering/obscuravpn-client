pub mod debug_bundle;
pub mod ipc;

pub fn user_config_dir() -> Option<camino::Utf8PathBuf> {
    xdg_base_dir("XDG_CONFIG_HOME", &[".config"])
}

pub fn ui_log_dir() -> Option<camino::Utf8PathBuf> {
    Some(xdg_base_dir("XDG_STATE_HOME", &[".local", "state"])?.join("obscura").join("logs"))
}

pub fn ui_config_dir() -> Option<camino::Utf8PathBuf> {
    Some(user_config_dir()?.join("obscura"))
}

fn xdg_base_dir(env_var: &str, home_relative: &[&str]) -> Option<camino::Utf8PathBuf> {
    let xdg_dir = std::env::var(env_var).ok().filter(|dir| !dir.is_empty());
    let home = std::env::var("HOME").ok().filter(|dir| !dir.is_empty());
    match (xdg_dir, home) {
        (Some(xdg_dir), _) => Some(camino::Utf8PathBuf::from(xdg_dir)),
        (None, Some(home)) => Some(camino::Utf8PathBuf::from_iter(
            std::iter::once(home.as_str()).chain(home_relative.iter().copied()),
        )),
        (None, None) => None,
    }
}
