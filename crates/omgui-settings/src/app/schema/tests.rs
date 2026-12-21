use super::*;

fn config(text: &str) -> Config { text.parse::<Table>().unwrap().try_into().unwrap() }

#[test]
fn reduce_motion_is_system_unless_set_and_only_saved_when_set() {
    assert_eq!(Config::default().reduce_motion, None);
    assert!(!toml::to_string(&Config::default()).unwrap().contains("reduce_motion"));
    for (text, expected) in [("reduce_motion = true", Some(true)), ("reduce_motion = false", Some(false))] {
        let loaded = config(text);
        assert_eq!(loaded.reduce_motion, expected);
        assert!(toml::to_string(&loaded).unwrap().contains(text), "{text} survives a save");
    }
}

#[test]
fn timeout_errors_still_precede_invalid_answers_across_unattended_rules() {
    let mut c = config("[unattended.approval]\ntimeout_secs = 10\nanswer = 'maybe'\n[unattended.form]\ntimeout_secs = 0\nanswer = '[]'");
    assert!(c.validate().unwrap_err().message.contains("unattended.form.timeout_secs"));
    c.unattended.form.as_mut().unwrap().timeout_secs = 1;
    assert!(c.validate().unwrap_err().message.contains("unattended.approval.answer"));
}
