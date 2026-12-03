//! A workstream whose branch lives on the forge. Port of the wording in
//! `apps/api/src/domain/forge-workspace.ts` that this server answers with;
//! the rest of that module (the forge comparison, unpushed work) stays there.

/// `forgeTerminalMessage`: why nothing runs in a forge workstream's checkout on the control plane.
pub fn forge_terminal_message(runtime_name: Option<&str>) -> String {
    let place = match runtime_name {
        Some(name) if !name.is_empty() => format!("on {name}, the computer that last ran it"),
        _ => "on the computer that runs it".to_string(),
    };
    format!("This workstream's checkout lives {place}, not on the control plane, so a terminal cannot open here.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_names_the_computer_that_last_ran_the_work() {
        assert_eq!(
            forge_terminal_message(Some("Studio")),
            "This workstream's checkout lives on Studio, the computer that last ran it, not on the control plane, so a terminal cannot open here."
        );
        assert!(forge_terminal_message(Some("")).contains("lives on the computer that runs it"));
        assert!(forge_terminal_message(None).contains("lives on the computer that runs it"));
    }
}
