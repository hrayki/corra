pub const ACCESS_DIR: &str = "~/.corra/access";
pub const VISITS_DIR: &str = "~/.corra/visits";

pub fn project_tools_in_shell(project: crate::ProjectId) -> String {
    format!("$HOME/.corra/setup/{project}/mise.toml")
}
