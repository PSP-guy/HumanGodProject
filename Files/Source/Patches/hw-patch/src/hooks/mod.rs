//! Hook orchestrator: waits for `GameAssembly.dll` & IL2CPP domain outside `DllMain` Loader Lock,
//! then installs Stage A (early URL redirect) and Stage B (free shop, shop prices, auto login, chat scroll, lobby adjutant, event dates, event pass, map titles, map pictures, entrances, damage effects, landings, supports).

pub mod auto_login;
pub mod borrowed_map;
pub mod chat_scroll;
pub mod chat_unlock;
pub mod damage_effect;
pub mod entrance;
pub mod event_dates;
pub mod event_end;
pub mod event_page;
pub mod free_shop;
pub mod gacha_stage;
pub mod landing;
pub mod lobby_adjutant;
pub mod map_background;
pub mod map_title;
pub mod mods;
pub mod no_guard;
pub mod prize_text;
pub mod shop_price;
pub mod support;
pub mod url_redirect;

use std::thread;
use std::time::Duration;

use crate::config::PatchConfig;
use crate::crash_guard::{self, guarded, try_call, Fuse};
use crate::il2cpp::Il2CppApi;
use crate::logger;
use crate::runtime_ready;

static INSTALL_URL: Fuse = Fuse::new("install.url_redirect");
static INSTALL_SHOP: Fuse = Fuse::new("install.free_shop");
static INSTALL_PRICE: Fuse = Fuse::new("install.shop_price");
static INSTALL_LOGIN: Fuse = Fuse::new("install.auto_login");
static INSTALL_CHAT: Fuse = Fuse::new("install.chat_scroll");
static INSTALL_CHAT_UNLOCK: Fuse = Fuse::new("install.chat_unlock");
static INSTALL_EVENTS: Fuse = Fuse::new("install.event_dates");
static INSTALL_PRIZES: Fuse = Fuse::new("install.prize_text");
static INSTALL_END: Fuse = Fuse::new("install.event_end");
static INSTALL_PAGE: Fuse = Fuse::new("install.event_page");
static INSTALL_BACKGROUND: Fuse = Fuse::new("install.map_background");
static INSTALL_TITLE: Fuse = Fuse::new("install.map_title");
static INSTALL_MODS: Fuse = Fuse::new("install.mods");
static INSTALL_NO_GUARD: Fuse = Fuse::new("install.no_guard");
static INSTALL_ENTRANCE: Fuse = Fuse::new("install.entrance");
static INSTALL_DAMAGE: Fuse = Fuse::new("install.damage_effect");
static INSTALL_LANDING: Fuse = Fuse::new("install.landing");
static INSTALL_SUPPORT: Fuse = Fuse::new("install.support");
static INSTALL_LOBBY: Fuse = Fuse::new("install.lobby_adjutant");
static INSTALL_GACHA: Fuse = Fuse::new("install.gacha_stage");

pub fn bootstrap_worker() {
    // First, before anything slow: the game must not get to look up il2cpp_init before us.
    let watching = runtime_ready::watch();
    let cfg = PatchConfig::load_from_exe_dir();
    logger::init(&cfg.pipe_name);
    logger::log_line(
        "bootstrap",
        &format!(
            "hw-patch v{} started (redirect={} url={} shop={} auto_login={} chat_fix={})",
            env!("CARGO_PKG_VERSION"),
            cfg.redirect_url,
            cfg.enable_url_redirect,
            cfg.enable_free_shop,
            cfg.enable_auto_login,
            cfg.enable_chat_scroll_fix,
        ),
    );
    if !watching {
        logger::log_line("runtime", "cannot watch il2cpp_init, will wait for the game window");
    }
    crash_guard::install();

    if cfg.enable_url_redirect {
        url_redirect::ensure_process_no_proxy();
    }

    // 1) Wait for the IL2CPP runtime. No export may be called before this returns.
    if !runtime_ready::wait(Duration::from_secs(120)) {
        logger::push_diag_event("bootstrap_timeout", "IL2CPP runtime did not start within 120s");
        return;
    }
    let mut api_opt: Option<Il2CppApi> = None;
    for _ in 0..600 {
        unsafe {
            if let Some(api) = Il2CppApi::try_resolve() {
                if try_call(|| api.ready_domain()).ok().flatten().is_some() {
                    api_opt = Some(api);
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }

    let Some(api) = api_opt else {
        logger::push_diag_event("bootstrap_timeout", "GameAssembly.dll or IL2CPP domain not ready within 60s");
        return;
    };

    // 2) Stage A: Install URL redirect as early as possible (before first /entrance/service-info-v2)
    let mut url_ok = !cfg.enable_url_redirect;
    if !url_ok {
        for _ in 0..200 {
            unsafe {
                if let Some(dom) = api.ready_domain() {
                    let install =
                        || guarded(&INSTALL_URL, false, || url_redirect::install(&api, dom, &cfg.redirect_url));
                    if api.with_thread(dom, install) == Some(true) {
                        url_ok = true;
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    // Mods next, before the game opens its first files.
    if cfg.enable_url_redirect {
        for _ in 0..200 {
            let is_done = unsafe {
                api.ready_domain().and_then(|dom| {
                    api.with_thread(dom, || {
                        guarded(&INSTALL_MODS, true, || mods::install(&api, dom, &cfg.redirect_url))
                    })
                })
            };
            if is_done == Some(true) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    // 3) Stage B: Wait for Assembly-CSharp.dll and install gameplay UI hooks
    let mut no_guard_ok = false;
    let mut events_ok = !cfg.enable_url_redirect;
    let mut prizes_ok = false;
    let mut end_ok = false;
    let mut page_ok = false;
    let mut title_ok = false;
    let mut background_ok = false;
    let mut entrance_ok = false;
    let mut damage_ok = false;
    let mut landing_ok = false;
    let mut support_ok = false;
    let mut shop_ok = !cfg.enable_free_shop;
    let mut price_ok = !cfg.enable_free_shop;
    let mut login_ok = !cfg.enable_auto_login;
    let mut chat_ok = !cfg.enable_chat_scroll_fix;
    let mut chat_unlock_ok = false;
    let mut lobby_ok = !cfg.enable_lobby_fallback;
    let mut gacha_ok = false;

    for _ in 0..300 {
        if no_guard_ok
            && events_ok
            && prizes_ok
            && end_ok
            && page_ok
            && title_ok
            && background_ok
            && entrance_ok
            && damage_ok
            && landing_ok
            && support_ok
            && shop_ok
            && price_ok
            && login_ok
            && chat_ok
            && chat_unlock_ok
            && lobby_ok
            && gacha_ok
        {
            break;
        }
        unsafe {
            if let Some(dom) = api.ready_domain() {
                let _ = api.with_thread(dom, || {
                    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
                        return;
                    }
                    // Bypass client-side Uncheater/AppGuard before Title screen triggers ServerAuthAsync.
                    if !no_guard_ok {
                        no_guard_ok = guarded(&INSTALL_NO_GUARD, true, || no_guard::install(&api, dom));
                    }
                    // First, because these tables are read right after the login.
                    if !events_ok {
                        events_ok =
                            guarded(&INSTALL_EVENTS, true, || event_dates::install(&api, dom, &cfg.redirect_url));
                    }
                    if !page_ok {
                        page_ok = guarded(&INSTALL_PAGE, true, || event_page::install(&api, dom));
                    }
                    if !prizes_ok {
                        prizes_ok = guarded(&INSTALL_PRIZES, true, || prize_text::install(&api, dom));
                    }
                    if !end_ok {
                        end_ok = guarded(&INSTALL_END, true, || event_end::install(&api, dom));
                    }
                    if !background_ok {
                        background_ok = guarded(&INSTALL_BACKGROUND, true, || map_background::install(&api, dom));
                    }
                    if !title_ok {
                        title_ok = guarded(&INSTALL_TITLE, true, || map_title::install(&api, dom));
                    }
                    if !entrance_ok {
                        entrance_ok = guarded(&INSTALL_ENTRANCE, true, || entrance::install(&api, dom));
                    }
                    if !damage_ok {
                        damage_ok = guarded(&INSTALL_DAMAGE, true, || damage_effect::install(&api, dom));
                    }
                    if !landing_ok {
                        landing_ok = guarded(&INSTALL_LANDING, true, || landing::install(&api, dom));
                    }
                    if !support_ok {
                        support_ok = guarded(&INSTALL_SUPPORT, true, || support::install(&api, dom));
                    }
                    if !shop_ok {
                        shop_ok = guarded(&INSTALL_SHOP, false, || free_shop::install(&api, dom));
                    }
                    if !price_ok {
                        price_ok = guarded(&INSTALL_PRICE, true, || shop_price::install(&api, dom));
                    }
                    if !login_ok {
                        login_ok = guarded(&INSTALL_LOGIN, false, || auto_login::install(&api, dom));
                    }
                    if !chat_ok {
                        chat_ok = guarded(&INSTALL_CHAT, false, || chat_scroll::install(&api, dom));
                    }
                    if !chat_unlock_ok {
                        chat_unlock_ok = guarded(&INSTALL_CHAT_UNLOCK, true, || chat_unlock::install(&api, dom));
                    }
                    if !lobby_ok {
                        lobby_ok = guarded(&INSTALL_LOBBY, false, || lobby_adjutant::install(&api, dom));
                    }
                    if !gacha_ok {
                        gacha_ok = guarded(&INSTALL_GACHA, true, || gacha_stage::install(&api, dom));
                    }
                });
            }
        }
        if no_guard_ok
            && events_ok
            && prizes_ok
            && end_ok
            && page_ok
            && title_ok
            && background_ok
            && entrance_ok
            && damage_ok
            && landing_ok
            && support_ok
            && shop_ok
            && price_ok
            && login_ok
            && chat_ok
            && chat_unlock_ok
            && lobby_ok
            && gacha_ok
        {
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }

    logger::push_diag_event(
        "hw_patch_ready",
        &format!("url={url_ok} no_guard={no_guard_ok} shop={shop_ok} prices={price_ok} auto_login={login_ok} chat_scroll={chat_ok} chat_unlock={chat_unlock_ok} lobby={lobby_ok} gacha_stage={gacha_ok} events={events_ok} prize_text={prizes_ok} event_end={end_ok} event_page={page_ok} map_title={title_ok} map_background={background_ok} entrance={entrance_ok} damage_effect={damage_ok} landing={landing_ok} support={support_ok}"),
    );
}
