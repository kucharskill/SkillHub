pub const HTTP_PORT: u16 = 31323;
#[cfg(windows)]
pub const CONFIG: &str = "skillhub.yaml";
#[cfg(windows)]
pub const API: &str = "https://api.github.com/repos/kucharskill/SkillHub/releases/latest";
#[cfg(windows)]
pub fn load(dir: &std::path::Path) -> std::io::Result<serde_json::Value> {
    serde_yaml_ng::from_slice(&std::fs::read(dir.join(CONFIG))?).map_err(std::io::Error::other)
}
