// SPDX-License-Identifier: Apache-2.0
//! Askpass: ssh asks whether to trust an unknown host key.

/// OpenSSH ends this prompt with "(yes/no/[fingerprint])? ".
pub fn matches(prompt: &str) -> bool {
    prompt.trim_end().ends_with("(yes/no/[fingerprint])?")
}

/// Shows ssh's message with its fingerprint; Connect answers "yes".
/// Cancel is the default, so Enter never trusts a key by accident.
pub fn show(prompt: &str, answer: impl Fn(Option<String>) + 'static) {
    // The buttons replace ssh's closing yes/no question.
    let message = prompt
        .trim_end()
        .rsplit_once('\n')
        .map_or(prompt, |(message, _)| message);
    super::dialog(
        None,
        Some("The identity of the remote computer cannot be verified."),
        message,
        None,
        &["Co_nnect", "_Cancel"],
        1,
        move |response| answer((response == Some(0)).then(|| "yes".to_owned())),
    );
}
