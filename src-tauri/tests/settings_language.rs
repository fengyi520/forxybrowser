//! UI 语言的一次性迁移。
//!
//! 旧版本把界面语言默认成英文，并且把这个默认值写进了每一份
//! settings.json：任何一次保存都会把整个结构体回写一遍，走完首次引导也会。
//! 现在默认是中文，所以没有 `language_migrated` 标记的文件里存的 "en" 是那份
//! 遗留值，不是用户的选择 —— 读取时一律按中文处理；迁移之后用户主动选的英文
//! 则必须留得住。
//!
//! 每条用例都用独立的临时配置根，不碰真实配置目录。

use forxybrowser_lib::settings;
use serde_json::{json, Value};
use std::path::PathBuf;

/// 明文 JSON 会被照常读取（vault 只在有 magic 时解密）。
fn scratch(body: Value) -> PathBuf {
    let root: PathBuf =
        std::env::temp_dir().join(format!("forxy-settings-lang-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).expect("scratch config root");
    std::fs::write(root.join("settings.json"), body.to_string()).expect("write settings");
    forxybrowser_lib::set_config_root_for_test(Some(root.clone()));
    root
}

fn drop_scratch(root: PathBuf) {
    forxybrowser_lib::set_config_root_for_test(None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn legacy_english_is_read_as_the_chinese_default() {
    let root = scratch(json!({ "language": "en" }));
    let s = settings::load().expect("load legacy settings");
    drop_scratch(root);
    assert_eq!(s.language, "zh", "an unmigrated \"en\" is the leftover older builds wrote");
    assert!(s.language_migrated, "the value is marked as past the migration");
}

#[test]
fn a_file_without_a_language_is_chinese() {
    let root = scratch(json!({ "theme": "dark" }));
    let s = settings::load().expect("load settings");
    drop_scratch(root);
    assert_eq!(s.language, "zh");
}

#[test]
fn english_picked_after_the_migration_survives_a_save_and_a_reload() {
    let root = scratch(json!({ "language": "en" }));
    // 启动器自己写设置走的就是这条 load → mutate → save。这里模拟用户在升级后
    // 把语言主动选回英文：标记位必须随这次保存落盘，否则下次启动又被迁回中文。
    settings::update(|s| {
        assert_eq!(s.language, "zh", "the writer already sees the migrated value");
        s.language = "en".into();
        Ok(())
    })
    .expect("pick English");
    let s = settings::load().expect("reload");
    drop_scratch(root);
    assert_eq!(s.language, "en", "an English picked on purpose must stick");
    assert!(s.language_migrated);
}
