use orqis_protocol::Project;

pub fn project_note(project: Option<&Project>) -> String {
    let Some(p) = project else {
        return String::new();
    };
    let mut parts = vec![format!("Project: {}", p.name)];
    if !p.description.is_empty() {
        parts.push(p.description.clone());
    }
    if !p.instructions.is_empty() {
        parts.push(format!("Instructions:\n{}", p.instructions));
    }
    parts.join("\n\n")
}
