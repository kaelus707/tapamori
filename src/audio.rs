//! Live audio/media state shown on the deck.

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct LiveState {
    pub volume: Option<u8>,
    pub muted: Option<bool>,
    pub playing: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_state_json_uses_null_for_unknown() {
        assert_eq!(
            serde_json::to_value(LiveState::default()).unwrap(),
            serde_json::json!({"volume":null,"muted":null,"playing":null})
        );
    }
}
