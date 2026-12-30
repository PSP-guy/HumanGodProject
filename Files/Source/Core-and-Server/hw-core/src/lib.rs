//! Horizon Walker PS — Core Domain Engine, Generated C# DTOs & Normalized SQLite Storage (`hw-core`).

pub mod catalog;
pub mod chat_tables;
pub mod dto;
pub mod event_tables;
pub mod gacha_tables;
pub mod game_error;
pub mod game_tables;
pub mod growth_tables;
pub mod item_tables;
pub mod mission_tables;
pub mod mode_tables;
pub mod random;
pub mod reset_clock;
pub mod sanitizer;
pub mod shop_tables;
pub mod stage_tables;
pub mod storage;
pub mod table;

pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::dto::{NormalShopInfo, ResponseAuth, REST_ROUTES};
    use super::sanitizer::{build_sanitized_all_user_data, ok_result};
    use super::storage::NormalizedStore;

    #[test]
    fn normal_shop_info_serializes_as_exact_csharp_5_element_msgpack_array() {
        let info = NormalShopInfo {
            reset_cnt: 3u8,
            reset_time: 1_797_950_000_000i64,
            shop_tab_type: 1u8,
            shop_table_id: 2u16,
            buy_cnts: Some(vec![0i8, 5i8, 127i8]),
        };
        let wire = rmp_serde::to_vec(&info).expect("serialize NormalShopInfo");
        assert_eq!(wire[0], 0x95, "Expected MsgPack fixarray(5) 0x95, got 0x{:02X}", wire[0]);
        let decoded: NormalShopInfo = rmp_serde::from_slice(&wire).expect("deserialize NormalShopInfo");
        assert_eq!(decoded, info);
    }

    #[test]
    fn response_auth_inherits_key0_response_result_and_serializes_19_elements() {
        let auth = ResponseAuth {
            result: ok_result(),
            is_regi_account: false,
            uid: 10001i64,
            server_sync_time: 1_797_950_000_000i64,
            session_key: Some("sess_local_123".to_string()),
            authenticated_platforms: Some(vec![0i8, 4i8]),
            ..Default::default()
        };
        let wire = rmp_serde::to_vec(&auth).expect("serialize ResponseAuth");
        assert_eq!(&wire[0..3], &[0xDC, 0x00, 0x13], "Expected MsgPack array16(19)");
        let decoded: ResponseAuth = rmp_serde::from_slice(&wire).expect("deserialize ResponseAuth");
        assert!(decoded.result.as_ref().unwrap().result);
        assert_eq!(decoded.result.as_ref().unwrap().error_code, 200);
        assert_eq!(decoded.uid, 10001);
        assert_eq!(REST_ROUTES.len(), 225);
    }

    #[test]
    fn normalized_store_auto_recovers_after_external_db_wipe() {
        let tmp = std::env::temp_dir().join(format!("hw_core_wipe_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dbp = tmp.join("local_save.db");
        let store = NormalizedStore::open(&dbp).unwrap();

        let b1 = store.load_account_bundle("steam_test_1").unwrap();
        assert_eq!(b1.account.nickname, "Commander");
        assert_eq!(b1.heroes.len(), 1);

        // Simulate external New Game DB wipe while store is alive
        let _ = std::fs::remove_file(&dbp);
        let _ = std::fs::remove_file(format!("{}-wal", dbp.display()));
        let _ = std::fs::remove_file(format!("{}-shm", dbp.display()));

        let b2 = store.load_account_bundle("steam_test_2").unwrap();
        let (aud, _) = build_sanitized_all_user_data(b2);
        let ub = aud.user_base_data.as_ref().unwrap();
        assert_eq!(ub.active_party_id, 1);
        assert!(ub.stage_latest_update_time > 10_000_000_000);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn batch_d_chat_board_friendship_and_gm_reset_work() {
        let tmp = std::env::temp_dir().join(format!("hw_core_batch_d_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let store = NormalizedStore::open(tmp.join("batch_d.db")).unwrap();
        let acc = "batch_d_user";

        // 1. Whisper Chat start -> end
        let started = store.start_app_chattings(acc, &[302]).unwrap();
        assert_eq!(started[0].chatting_state, 1);
        let ended = store.end_app_chatting(acc, 302, vec![1, 2]).unwrap();
        assert_eq!(ended.0.chatting_state, 2);
        assert_eq!(store.load_app_chattings(acc).unwrap().len(), 1);

        // 2. Whisper Plus board start -> comment step -> like
        store.start_app_boards(acc, &[7]).unwrap();
        let b1 = store.comment_on_board(acc, 7, 1, 2).unwrap().0;
        assert_eq!(b1.app_board_comment_steps.unwrap(), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let b2 = store.like_board(acc, 7).unwrap().0;
        assert_eq!(b2.is_favorite, 1);

        // 3. Tutorial bitwise OR + GM currency & reset
        assert_eq!(store.update_tutorial_step_bit(acc, 0b0011).unwrap(), 0b0011);
        assert_eq!(store.update_tutorial_step_bit(acc, 0b0100).unwrap(), 0b0111);
        store.gm_set_currency(acc, 999_999, 50_000, 10_000).unwrap();
        assert_eq!(store.current_wealth(acc).unwrap().gold, 999_999);
        store.gm_reset_account(acc).unwrap();
        assert_eq!(store.current_wealth(acc).unwrap().gold, 15_000);
        assert!(store.load_app_chattings(acc).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
