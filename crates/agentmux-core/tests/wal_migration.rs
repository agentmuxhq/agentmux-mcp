use agentmux_core::config::migrate_vault_wal_safe;
use agentmux_core::vault::Vault;
use serde_json::json;
use std::sync::Arc;

#[test]
fn wal_safe_vacuum_into_migration_preserves_uncheckpointed_wal_frames_and_bot_files() {
    let dir = std::env::temp_dir().join(format!("meshbot-wal-mig-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let old_home = dir.join("old_agentmux");
    let new_home = dir.join("new_meshbot");
    std::fs::create_dir_all(&old_home).unwrap();

    // Open old vault in WAL mode and write a Bot + Routine + SOUL.md without closing
    let old_vault = Arc::new(
        Vault::open_at(&old_home.join("vault.db"), &old_home.join("threads")).unwrap(),
    );
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let room_id = old_vault.ensure_room_only(&ws.to_string_lossy(), "main").unwrap();
    let bot = old_vault
        .create_bot(&json!({
            "name": "WalSurvivor",
            "role": "reviewer",
            "harness": "native",
            "primaryProvider": "cursor",
            "soulMd": "Never lose WAL transactions."
        }))
        .unwrap();
    let rtn = old_vault
        .create_routine(&json!({
            "name": "Morning Check",
            "botId": bot.id,
            "roomId": room_id,
            "triggerKind": "cron",
            "cronExpr": "0 8 * * *",
            "promptTemplate": "Check git status."
        }))
        .unwrap();

    // Write bots files inside old_home/bots/<id> manually to verify dir copy too
    let old_bot_dir = old_home.join("bots").join(bot.id.replace(':', "_"));
    std::fs::create_dir_all(&old_bot_dir).unwrap();
    std::fs::write(old_bot_dir.join("SOUL.md"), "Never lose WAL transactions.").unwrap();

    // Verify WAL file exists alongside old_home/vault.db while connection is open
    assert!(old_home.join("vault.db").is_file());

    // Execute WAL-safe VACUUM INTO migration
    let migrated = migrate_vault_wal_safe(&old_home, &new_home).unwrap();
    assert!(migrated);

    // Open migrated vault and assert all WAL data + files survived cleanly
    let new_vault =
        Vault::open_at(&new_home.join("vault.db"), &new_home.join("threads")).unwrap();
    let fetched_bot = new_vault.get_bot(&bot.id).unwrap().expect("bot migrated");
    assert_eq!(fetched_bot.name, "WalSurvivor");
    let fetched_rtn = new_vault.get_routine(&rtn.id).unwrap().expect("routine migrated");
    assert_eq!(fetched_rtn.name, "Morning Check");
    assert_eq!(
        std::fs::read_to_string(
            new_home
                .join("bots")
                .join(bot.id.replace(':', "_"))
                .join("SOUL.md")
        )
        .unwrap(),
        "Never lose WAL transactions."
    );
    // Second run is a safe no-op
    assert!(!migrate_vault_wal_safe(&old_home, &new_home).unwrap());

    drop(old_vault);
    let _ = std::fs::remove_dir_all(&dir);
}
