use betake_adapter_protocol::ops;
use betake_core::Deadline;
use betake_protocol::Object;

use super::admission::Admitted;
use super::commands::{PageGetTitle, PageGetUrl};
use super::kind::OnEngine;
use crate::adapter_client::EngineError;
use crate::json::text;

pub async fn get_url(
    admitted: &Admitted<PageGetUrl>,
    deadline: &Deadline,
) -> Result<Object, EngineError> {
    let tab_id = admitted.tab().in_adapter().clone();
    let url = admitted.send(ops::GetUrl { tab_id }, deadline)?.await?;
    let mut result = Object::new();
    result.insert("url", text(url));
    Ok(result)
}

pub async fn get_title(
    admitted: &Admitted<PageGetTitle>,
    deadline: &Deadline,
) -> Result<Object, EngineError> {
    let tab_id = admitted.tab().in_adapter().clone();
    let title = admitted.send(ops::GetTitle { tab_id }, deadline)?.await?;
    let mut result = Object::new();
    result.insert("title", text(title));
    Ok(result)
}
