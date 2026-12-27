pub const HTTP_PORT: u16 = 31323;
pub const CONFIG: &str = "skill-hub.json";
pub const API: &str = "https://api.github.com/repos/kucharskill/SkillHub/releases/latest";
#[cfg(windows)]
pub fn load(dir: &std::path::Path) -> std::io::Result<serde_json::Value> {
    crate::profile::read_json(&dir.join(CONFIG))
}
