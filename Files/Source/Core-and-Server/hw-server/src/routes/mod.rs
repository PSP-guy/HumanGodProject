//! Route registry of `hw-server`:
//! - Batch A: Health, Assets, Downloads, Entrance, Auth, Lobby
//! - Batch B: Hero, Inheritance, Shop, Gacha, Inventory & Mail
//! - Batch C: Stage, WarGame, Special Training, Mission & SeasonPass, Event & Attendance
//! - Batch D: Friendship/Whisper Chat & Plus, Tutorial, GM Save-Editor API

pub mod assets;
pub mod auth;
pub mod backstory;
pub mod cdn;
pub mod chat;
pub mod contents;
pub mod dungeon;
pub mod entrance;
pub mod event;
pub mod gacha;
pub mod gm;
pub mod growth;
pub mod hero;
pub mod inheritance;
pub mod inventory;
pub mod lobby;
pub mod minigame;
pub mod mission;
pub mod party;
pub mod shop;
pub mod stage;
pub mod training;
pub mod tribute;
pub mod tutorial;
pub mod wargame;

use axum::extract::{DefaultBodyLimit, State};
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum::Router;

use hw_core::dto::REST_ROUTES;

use crate::{guard, news, SharedState};

/// The saved rounds of a long battle are bigger than the default limit of 2 MB.
const MAX_REQUEST_BYTES: usize = 64 << 20;

pub fn router(state: SharedState) -> Router {
    let registrations = REST_ROUTES.iter().map(|(path, _)| *path).filter(|p| p.starts_with("/auth/regist-"));
    let logins = REST_ROUTES.iter().map(|(path, _)| *path).filter(|p| p.starts_with("/auth/") && p.ends_with("-auth"));
    let router = registrations.fold(Router::new(), |r, path| r.route(path, post(auth::regist)));
    logins
        .fold(router, |r, path| r.route(path, post(auth::login)))
        // Batch A: Health, Assets, Entrance, Auth, Lobby
        .route("/health", get(assets::health))
        .route("/assets/{*path}", get(assets::serve_asset))
        .route("/cdn/{platform}/{version}/{target}/{file}", get(cdn::resource))
        .route("/localizedNotice/{language}/{branch}/{file}", get(cdn::notice))
        .route("/entrance/service-info-v2", post(entrance::service_info_v2))
        .route("/auth/re-login", post(auth::re_login))
        .route("/lobby/send-steam-firebase-ga4-event", post(lobby::ok_base))
        .route("/lobby/change-nickname", post(lobby::change_nickname))
        .route("/backstory/all-infos", post(backstory::infos))
        .route("/backstory/start-battle", post(backstory::start_battle))
        .route("/backstory/end-battle", post(backstory::end_battle))
        .route("/backstory/select-back-story-reward-id", post(backstory::select_reward))
        .route("/backstory/receive-reward", post(backstory::receive_reward))
        .route("/backstory/buy-back-story-shop-item", post(backstory::buy))
        .route("/trait/trait-all-infos", post(growth::trait_infos))
        .route("/hero/accessory-inventory-infos", post(lobby::accessory_infos))
        .route("/minigame/all-play-infos", post(minigame::infos))
        .route("/minigame/mini-game-end", post(minigame::end))
        .route("/minigame/receive-minigame-clear-reward", post(minigame::claim))
        .route("/minigame/buy-minigame-shop-item", post(minigame::buy))
        // Batch B: Hero, Inheritance, Shop, Gacha, Inventory & Mail
        .route("/hero/active-heros-party", post(party::active_heros_party))
        .route("/hero/set-heros-party", post(party::set_heros_party))
        .route("/hero/delete-heros-party", post(party::delete_heros_party))
        .route("/hero/mercenary-lock", post(hero::mercenary_lock))
        .route("/hero/equip-skin", post(hero::equip_skin))
        .route("/hero/mercenary-retire", post(hero::mercenary_retire))
        .route("/hero/change-body-size", post(hero::change_body_size))
        .route("/hero/hero-accessory-change-equip-data", post(hero::change_accessory))
        .route("/hero/active-weapon-skin-slot", post(hero::active_weapon_skin_slot))
        .route("/hero/raise-rarity", post(hero::raise_rarity))
        .route("/hero/class-advancement", post(hero::class_advancement))
        .route("/skill/levelup", post(hero::skill_level_up))
        .route("/hero/transfer-hero-trait", post(hero::transfer_hero_trait))
        .route("/hero/delete-hero-trait", post(hero::delete_hero_trait))
        .route("/hero/change-demigod", post(hero::change_demigod))
        .route("/hero/demigod-reset-skill", post(hero::demigod_reset_skill))
        .route("/hero/demigod-select-skill", post(hero::demigod_select_skill))
        .route("/hero/god-road-upgrade-level", post(hero::god_road_upgrade_level))
        .route("/hero/god-road-reset-level", post(hero::god_road_reset_level))
        .route("/hero/start-hero-secret-room", post(hero::start_secret_room))
        .route("/hero/start-hero-double-body-secret-room", post(hero::start_double_secret_room))
        .route("/items/use-hero-exp-item", post(growth::use_hero_exp_item))
        .route("/items/use-hero-skillbook-item", post(growth::use_skill_book))
        .route("/items/use-oil-item", post(growth::use_oil_item))
        .route("/items/use-trait-point-item", post(growth::use_trait_point_item))
        .route("/trait/trait-create", post(growth::trait_create))
        .route("/trait/trait-disassemble", post(growth::trait_disassemble))
        .route("/userbase/expand-inven", post(growth::expand_inven))
        .route("/userbase/set-config", post(growth::set_config))
        .route("/inheritance/upgrade-inheritance", post(inheritance::upgrade_inheritance))
        .route("/inheritance/upgrade-inheritance-skill", post(inheritance::upgrade_inheritance_skill))
        .route("/inheritance/reset-random-option", post(inheritance::reset_random_option))
        .route("/inheritance/selected-random-option", post(inheritance::selected_random_option))
        .route("/inheritance/equip-inheritance", post(inheritance::equip_inheritance))
        .route("/inheritance/inheritance-lock", post(inheritance::inheritance_lock))
        .route("/inheritance/disassemble-inheritance", post(inheritance::disassemble_inheritance))
        .route("/shop/get-normal-shop-list", post(shop::get_normal_shop_list))
        .route("/shop/buy-normal-shop-item", post(shop::buy_normal_shop_item))
        .route("/shop/buy-limited-shop-item", post(shop::buy_limited_shop_item))
        .route("/shop/get-daily-spawn-shop", post(shop::get_daily_spawn_shop))
        .route("/shop/buy-daily-spawn-shop-item", post(shop::buy_daily_spawn_shop_item))
        .route("/shop/reset-daily-spawn-shop", post(shop::reset_daily_spawn_shop))
        .route("/shop/reset-normal-shop", post(shop::reset_normal_shop))
        .route("/shop/iap-check-product", post(shop::iap_check_product))
        .route("/shop/iap-process-purchase", post(shop::iap_process_purchase))
        .route("/shop/iap-purchase-not-checked", post(shop::iap_purchase_not_checked))
        .route("/shop/buy-contents-ticket", post(shop::buy_contents_ticket))
        .route("/shop/get-monthly-pay-reward", post(shop::get_monthly_pay_reward))
        .route("/hero/refresh-waiting-list", post(gacha::refresh_waiting_list))
        .route("/hero/gacha-contract", post(gacha::gacha_contract))
        .route("/hero/refresh-reroll-gacha-waiting-list", post(gacha::refresh_dash))
        .route("/hero/free-reroll-gacha-contract", post(gacha::contract_dash))
        .route("/hero/reset-paid-reroll-gacha-count", post(gacha::banner_over))
        .route("/hero/set-focus-gacha-selected-data", post(gacha::banner_over))
        .route("/inheritance/refresh-weapon-reroll-gacha-waiting-list", post(gacha::banner_over))
        .route("/inheritance/free-weapon-reroll-gacha-contract", post(gacha::banner_over))
        .route("/inheritance/reset-paid-weapon-reroll-gacha-count", post(gacha::banner_over))
        .route("/items/use", post(inventory::use_item))
        .route("/items/use-lobby-bg-unlock-item", post(inventory::use_lobby_bg_unlock_item))
        .route("/mail/get-mail-count", post(inventory::get_mail_count))
        .route("/mail/get-mail-list", post(inventory::get_mail_list))
        .route("/mail/get-mail-reward", post(inventory::get_mail_reward))
        // Batch C: Stage, WarGame, Special Training, Mission & SeasonPass, Event & Attendance
        .route("/stage/all-infos", post(stage::all_infos))
        .route("/stage/start-battle", post(stage::start_battle))
        .route("/stage/end-battle", post(stage::end_battle))
        .route("/stage/start-daily-stage-battle", post(stage::start_daily))
        .route("/stage/end-daily-stage-battle", post(stage::end_daily))
        .route("/stage/save-battle-info", post(stage::save_battle_info))
        .route("/stage/get-battle-info", post(stage::get_battle_info))
        .route("/stage/reset-play-info", post(stage::reset_play_info))
        .route("/stage/battle-round-return", post(stage::battle_round_return))
        .route("/stage/start-dungeon", post(dungeon::start))
        .route("/stage/dungeon-interact-object", post(dungeon::interact))
        .route("/stage/dungeon-start-battle", post(dungeon::start_battle))
        .route("/stage/dungeon-end-battle", post(dungeon::end_battle))
        .route("/stage/end-dungeon", post(dungeon::end))
        .route("/stage/start-boss-choice", post(contents::start_boss))
        .route("/stage/end-boss-choice", post(contents::end_boss))
        .route("/stage/boss-choice-auto-clear", post(contents::sweep_boss))
        .route("/stage/start-crack-floor", post(contents::start_crack))
        .route("/stage/end-crack-floor", post(contents::end_crack))
        .route("/stage/start-harvest-stage", post(contents::start_harvest_battle))
        .route("/stage/end-harvest-stage", post(contents::end_harvest_battle))
        .route("/stage/start-trait-harvest", post(contents::start_guard))
        .route("/stage/trait-harvest-end", post(contents::end_guard))
        .route("/stage/reset-trait-harvest", post(contents::stop_guard))
        .route("/wargame/start-wargame", post(wargame::start))
        .route("/wargame/select-region", post(wargame::select_region))
        .route("/wargame/update-simulation", post(wargame::update))
        .route("/wargame/change-turn", post(wargame::change_turn))
        .route("/wargame/wargame-start-battle", post(wargame::start_battle))
        .route("/wargame/wargame-end-battle", post(wargame::end_battle))
        .route("/wargame/get-progress-reward", post(wargame::progress_reward))
        .route("/specialtraning/infos", post(training::infos))
        .route("/specialtraning/start-battle", post(training::start_battle))
        .route("/specialtraning/end-battle", post(training::end_battle))
        .route("/specialtraning/receive-reward", post(training::reward))
        .route("/missions/daily-mission-point-reward", post(mission::daily_point_reward))
        .route("/missions/weekly-mission-point-reward", post(mission::weekly_point_reward))
        .route("/missions/growth-mission-reward", post(mission::growth_reward))
        .route("/missions/growth-mission-line-reward", post(mission::growth_line_reward))
        .route("/achievement/reward", post(mission::achievement_reward))
        .route("/achievement/beginner-achievement-reward", post(mission::beginner_reward))
        .route("/seasonpass/seasonpass-reward-receive", post(mission::season_pass_reward))
        .route("/seasonpass/buy-seasonpass-point", post(mission::buy_season_pass_levels))
        .route("/lobby/receive-tribute", post(tribute::receive))
        .route("/lobby/receive-tribute-boost", post(tribute::boost))
        .route("/lobby/regular-attendance-reward", post(tribute::attendance))
        .route("/lobby/get-review-reward", post(tribute::review))
        .route("/lobby/get-pending-packet-data", post(tribute::pending_packets))
        .route("/missions/daily-mission-reward", post(mission::daily_mission_reward))
        .route("/missions/weekly-mission-reward", post(mission::weekly_mission_reward))
        .route("/seasonpass/infos", post(mission::season_pass_infos))
        .route("/events/infos", post(event::infos))
        .route("/events/live-event-start-battle", post(event::start_battle))
        .route("/events/live-event-end-battle", post(event::end_battle))
        .route("/events/live-event-battle-clear", post(event::sweep))
        .route("/events/buy-live-event-shop-item", post(event::buy))
        .route("/events/live-event-daily-mission-reward", post(event::daily_mission))
        .route("/events/live-event-daily-mission-point-reward", post(event::daily_points))
        .route("/events/live-event-achievement-reward", post(event::achievements))
        .route("/events/live-event-attendance-reward", post(event::attendance))
        .route("/events/start-live-event-sb-stage-battle", post(event::start_challenge))
        .route("/events/end-live-event-sb-stage-battle", post(event::end_challenge))
        .route("/events/reset-live-event-sb-stage-data", post(event::reset_challenge))
        .route("/events/live-event-sb-reward", post(event::challenge_reward))
        .route("/events/reset-live-event-shop", post(event::event_over))
        .route("/events/event-seasonpass-reward-receive", post(event::pass_reward))
        .route("/events/buy-event-seasonpass-point", post(event::buy_pass_levels))
        .route("/patch/event-dates", get(event::dates))
        .route("/patch/mods", get(|State(state): State<SharedState>| async move { state.mods() }))
        .route("/events/start-live-event-dw-stage-battle", post(event::start_defence))
        .route("/events/end-live-event-dw-stage-battle", post(event::end_defence))
        .route("/events/live-event-dw-reward", post(event::defence_reward))
        .route("/lobby/attendance-reward", post(event::attendance_over))
        // Batch D: Friendship / Whisper Chat & Plus / Tutorial
        .route("/friendship/app-chatting-all-infos", post(chat::app_chatting_all_infos))
        .route("/friendship/start-app-chatting", post(chat::start_app_chatting))
        .route("/friendship/end-app-chatting", post(chat::end_app_chatting))
        .route("/friendship/end-event", post(chat::end_friendship_event))
        .route("/friendship/present-item", post(chat::present_item))
        .route("/friendship/app-board-all-infos", post(chat::app_board_all_infos))
        .route("/friendship/start-app-board", post(chat::start_app_board))
        .route("/friendship/update-app-board_commentstep", post(chat::update_app_board_comment_step))
        .route("/friendship/update-app-board_favorite", post(chat::update_app_board_favorite))
        .route("/lobby/update-tutorial-step-bit", post(tutorial::update_tutorial_step_bit))
        .route("/hero/tutorial-gacha", post(tutorial::gacha))
        .route("/hero/tutorial-reward-hero", post(tutorial::reward_heroes))
        // Batch D: Local GM & Save Editor JSON API (for Phase 4 hw-launcher UI)
        .route("/api/gm/summary", get(gm::summary))
        .route("/api/gm/currency", post(gm::set_currency))
        .route("/api/gm/grant-hero", post(gm::grant_hero))
        .route("/api/gm/send-mail", post(gm::send_mail))
        .route("/api/gm/friendship", post(gm::set_friendship))
        .route("/api/gm/skip-tutorial", post(gm::skip_tutorial))
        .route("/api/gm/reset-save", post(gm::reset_save))
        .layer(from_fn_with_state(state.clone(), news::announce))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .with_state(state)
        .fallback(guard::unknown_route)
        .method_not_allowed_fallback(guard::wrong_method)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hw_core::dto::ResponseAuth;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn post_msgpack(addr: std::net::SocketAddr, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/x-msgpack\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP response header");
        let status_line = std::str::from_utf8(&raw[..split]).unwrap().lines().next().unwrap();
        let code: u16 = status_line.split_whitespace().nth(1).unwrap().parse().unwrap();
        (code, raw[split + 4..].to_vec())
    }

    #[tokio::test]
    async fn all_platform_auth_routes_return_valid_response_auth() {
        let login_paths: Vec<&str> = REST_ROUTES
            .iter()
            .map(|(path, _)| *path)
            .filter(|p| p.starts_with("/auth/") && p.ends_with("-auth"))
            .collect();
        assert_eq!(login_paths.len(), 12);
        for required in [
            "/auth/steam-auth",
            "/auth/steam-google-auth",
            "/auth/steam-apple-auth",
            "/auth/google-auth",
            "/auth/guest-auth",
        ] {
            assert!(login_paths.contains(&required), "missing login route {required}");
        }

        let dir = std::env::temp_dir().join(format!("hw_auth_routes_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = hw_core::storage::NormalizedStore::open(dir.join("t.db")).unwrap();
        let vfs = hw_vfs::AssetVfs::open(None, None).unwrap();
        let state = SharedState::new(crate::AppState::new(store, vfs, String::new(), None));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = crate::with_guards(router(state), addr);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let payload = rmp_serde::to_vec(&serde_json::json!([
            [false, "zh-cn", 3, 4, null, "1.61.3", "", "WindowsPlayer", 0, "76561198000000001", "dev", "PC", "Win11"],
            "4/0Abco6_test_google_auth_code"
        ]))
        .unwrap();

        for path in &login_paths {
            let (status, resp_bytes) = post_msgpack(addr, path, &payload).await;
            assert_eq!(status, 200, "route {path} returned {status}");
            let auth: ResponseAuth = rmp_serde::from_slice(&resp_bytes)
                .unwrap_or_else(|e| panic!("route {path} returned invalid ResponseAuth: {e}"));
            assert!(auth.result.as_ref().is_some_and(|r| r.result), "route {path} result != true");
            assert!(auth.uid > 0 && auth.user_datas.is_some(), "route {path} missing uid/user_datas");
            assert!(!auth.is_re_login, "route {path} unexpectedly set is_re_login");
        }

        let (status, resp_bytes) = post_msgpack(addr, "/auth/re-login", &payload).await;
        assert_eq!(status, 200);
        let relogin: ResponseAuth = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(relogin.result.as_ref().is_some_and(|r| r.result) && relogin.is_re_login);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
