use agentmux_core::browser::{hand_back, profile_allows_bot, status, take_over, ControllerKind};
use agentmux_core::sysmon;
use agentmux_core::vault::Vault;
use agentmux_core::Core;
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn browser_named_profiles_acls_lease_epochs_and_sysmon() {
    let dir = std::env::temp_dir().join(format!("meshbot-browser-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json"));
    }

    let vault = Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
    let core = Core::with_vault(vault);

    // 1. Default seeded profiles + custom named profile "Babur TV" with Bot ACL
    let defaults = core.vault.list_browser_profiles().unwrap();
    assert!(defaults.iter().any(|p| p.slug == "research"));
    assert!(defaults.iter().any(|p| p.slug == "work-logins"));

    let social_bot = core.vault.add_bot("SocialManager").unwrap();
    let coder_bot = core.vault.add_bot("CoderBot").unwrap();

    let babur = core
        .vault
        .create_browser_profile(&json!({
            "name": "Babur TV",
            "mode": "stealth",
            "allowedBots": [social_bot]
        }))
        .unwrap();
    assert!(profile_allows_bot(&babur, &social_bot));
    assert!(!profile_allows_bot(&babur, &coder_bot));

    // Unpermitted bot is blocked cleanly before touching Chrome
    let err = agentmux_core::browser::ensure_session(&core, &babur, &coder_bot)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("profile_access_denied"), "{err}");

    // 2. Epoch-safe Take Over / Hand Back control lease
    let s0 = status();
    let e0 = s0.epoch;
    let s1 = take_over(Some(&core), "phone-viewer-1");
    assert_eq!(s1.controller, ControllerKind::Human);
    assert!(s1.epoch > e0);

    // Bot is blocked with human_has_control while human holds Take Over
    let bot_err = agentmux_core::browser::ensure_session(&core, &babur, &social_bot)
        .await
        .unwrap_err();
    assert!(bot_err.to_string().contains("human_has_control"), "{bot_err}");

    // Wrong viewer without force epoch fails closed
    assert!(hand_back(Some(&core), "other-tab", None).is_err());
    // Stale epoch force fails closed
    assert!(hand_back(Some(&core), "other-tab", Some(s1.epoch - 1)).is_err());

    // Valid Hand Back (or matching force epoch) restores bot access
    let s2 = hand_back(Some(&core), "phone-viewer-1", None).unwrap();
    assert_eq!(s2.controller, ControllerKind::None);
    assert!(s2.epoch > s1.epoch);

    // 3. System Monitor telemetry sanity check
    let snap = sysmon::sample();
    assert!(snap.cpu_cores >= 1);
    assert!(snap.ram_total_mb > 0.0);
    assert!(snap.disk_total_gb > 0.0);
    assert!(snap.max_api_workers >= 1);
    assert!(snap.max_heavy_workers >= 1);
}
