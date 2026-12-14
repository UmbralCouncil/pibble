//! Frontend-neutral UI contracts shared by GTK and the upcoming winit UI.

/// Actions exposed by the persistent top bar and command palette.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TopBarAction {
    NewTab,
    Split,
    Search,
    Commands,
    PreviousTab,
    NextTab,
    NewSshSession,
}

impl TopBarAction {
    /// Stable user-facing labels. Frontends may render these as buttons,
    /// menu entries, or accessible action names.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NewTab => "+ Tab",
            Self::Split => "Split",
            Self::Search => "Search",
            Self::Commands => "Commands",
            Self::PreviousTab => "Previous Tab",
            Self::NextTab => "Next Tab",
            Self::NewSshSession => "SSH Session",
        }
    }

    pub const fn all() -> &'static [Self] {
        &[
            Self::NewTab,
            Self::Split,
            Self::Search,
            Self::Commands,
            Self::PreviousTab,
            Self::NextTab,
            Self::NewSshSession,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::TopBarAction;

    #[test]
    fn top_bar_contract_contains_required_actions() {
        let labels: Vec<_> = TopBarAction::all().iter().map(|a| a.label()).collect();
        assert!(labels.contains(&"+ Tab"));
        assert!(labels.contains(&"Search"));
        assert!(labels.contains(&"Commands"));
        assert!(labels.contains(&"SSH Session"));
    }
}
