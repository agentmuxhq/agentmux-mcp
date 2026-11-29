//! Is a message asking for **status** ("is it fixed?") or for **work** ("run the test again")?
//! Rules only, no model (milestone 3). English, Bengali and Banglish.
//!
//! Only short messages are classified: a long one that happens to say "status" is an ordinary
//! question. Status needs a status phrase and no work verb; both together are `Mixed` (answer the
//! status, then do the work once). Anything else is `Other`: an ordinary question for the agent.
//! Calling a status question "work" would wake an agent for nothing, so when in doubt it's `Other`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Status,
    Work,
    Mixed,
    Other,
}

/// Longest message (in characters) that is classified at all.
const MAX_CHARS: usize = 140;

/// Phrases that ask how things stand.
const STATUS: &[&str] = &[
    "is it fixed", "is this fixed", "was it fixed", "fixed yet", "is it done", "is it working", "does it work now",
    "did it work", "did it pass", "did the test pass", "did tests pass", "is it live", "is it deployed", "is it merged",
    "any update", "any news", "what's the status", "whats the status", "what is the status", "status?", "status update",
    "how is it going", "where are we", "progress?", "update?", "done?", "fixed?", "passed?", "live?",
    // Banglish
    "fix hoise", "fix hoyeche", "fix hoyse", "thik hoise", "thik hoyeche", "thik hoyse", "live hoise", "live hoyeche",
    "hoise naki", "hoyeche naki", "ki obostha", "ki obosta", "ki update", "kaj hoise", "kaj hoyeche", "pass hoise",
    "pass koreche", "deploy hoise", "deploy hoyeche",
    // Bengali
    "ঠিক হইছে", "ঠিক হয়েছে", "ঠিক হয়েছে", "ফিক্স হইছে", "ফিক্স হয়েছে", "হইছে নাকি", "হয়েছে নাকি", "কী অবস্থা", "কি অবস্থা",
    "লাইভ হইছে", "লাইভ হয়েছে", "পাস হইছে", "পাস করেছে", "কাজ হইছে", "কাজ হয়েছে", "আপডেট কী", "আপডেট কি",
];

/// Words that ask for something to be done (matched as whole words).
const WORK_WORDS: &[&str] = &[
    "run", "rerun", "re-run", "fix", "deploy", "redeploy", "retry", "redo", "rebuild", "build", "release", "ship", "merge",
    "revert", "restart", "chalao", "chalaw", "koro", "koren", "abar",
    "চালাও", "চালান", "রান", "আবার", "করো", "করেন", "ঠিক করো", "ঠিক করেন", "ডিপ্লয়",
];

/// Phrases that ask for something to be done.
const WORK_PHRASES: &[&str] = &["try again", "test again", "do it again", "one more time", "if not", "otherwise"];

pub fn classify(text: &str) -> Intent {
    let t = text.trim().to_lowercase();
    if t.is_empty() || t.chars().count() > MAX_CHARS {
        return Intent::Other;
    }
    let status = STATUS.iter().any(|p| t.contains(p));
    // Work is looked for in what's left once the status phrases are taken out ("fix hoise" asks
    // whether it's fixed; the "fix" in it isn't a request).
    let mut rest = t.clone();
    for p in STATUS {
        rest = rest.replace(p, " ");
    }
    let words: Vec<&str> = rest.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '\'' || is_bengali_mark(c))).filter(|w| !w.is_empty()).collect();
    let work = WORK_WORDS.iter().any(|w| words.contains(w) || (w.contains(' ') && rest.contains(w))) || WORK_PHRASES.iter().any(|p| rest.contains(p));
    match (status, work) {
        (true, true) => Intent::Mixed,
        (true, false) => Intent::Status,
        (false, true) => Intent::Work,
        _ => Intent::Other,
    }
}

/// Bengali vowel signs and the virama are not `is_alphanumeric` but belong inside a word.
fn is_bengali_mark(c: char) -> bool {
    ('\u{0980}'..='\u{09FF}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_work_mixed_and_other() {
        for s in ["is it fixed?", "Is it fixed", "any update?", "did the test pass?", "status?", "live hoise?", "fix hoise naki", "ঠিক হইছে?", "কি অবস্থা?", "ki obostha"] {
            assert_eq!(classify(s), Intent::Status, "{s}");
        }
        for s in ["run the test again", "rerun it", "abar run koro", "আবার রান করো", "deploy it", "try again please", "fix the login bug"] {
            assert_eq!(classify(s), Intent::Work, "{s}");
        }
        for s in ["is it fixed? if not run it again", "did it pass? rerun otherwise", "ঠিক হইছে? না হলে আবার চালাও"] {
            assert_eq!(classify(s), Intent::Mixed, "{s}");
        }
        // Ordinary questions, and long messages that merely mention status, are left alone.
        for s in ["what does the PostHog init do?", "summarise the funnel numbers", "fixed costs for the plan", ""] {
            assert_eq!(classify(s), Intent::Other, "{s}");
        }
        let long = format!("Please explain the whole release status process for the new pricing page in detail, {}", "x".repeat(80));
        assert_eq!(classify(&long), Intent::Other);
        // "fixed" doesn't contain the work word "fix".
        assert_eq!(classify("fixed?"), Intent::Status);
    }
}
