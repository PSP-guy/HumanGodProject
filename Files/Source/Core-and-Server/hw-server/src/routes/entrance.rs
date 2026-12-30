//! Entrance routes: `/entrance/service-info-v2`.

use axum::extract::State;

use hw_core::dto::{ResponseServiceEnteranceInfoV2, ServerPalyDataV2};
use hw_core::sanitizer::ok_result;

use crate::api::ApiResult;
use crate::{msgpack_response, SharedState, RESOURCE_VERSION};

pub async fn service_info_v2(State(state): State<SharedState>) -> ApiResult {
    let base = state.public_base_url.clone();
    let resp = ResponseServiceEnteranceInfoV2 {
        result: ok_result(),
        version_update_state: 0,
        is_maintenance: false,
        download_url: Some(format!("{base}/cdn")),
        maintenance_data: None,
        server_paly_data: Some(Box::new(ServerPalyDataV2 {
            update_url: Some(format!("{base}/cdn")),
            server_url: Some(base),
            resource_version: Some(RESOURCE_VERSION.to_string()),
            chatting_server_url: Some(String::new()),
            ex_data1: Some("1".to_string()),
            ex_data2: Some(String::new()),
            ex_data3: Some(String::new()),
        })),
    };
    Ok(msgpack_response(&resp))
}
