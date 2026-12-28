//! Both restore paths publish the same refreshed snapshot. Keep the wire
//! shapes disjoint so a partial selection can never execute a full restore.
use super::{
    branch_workspace, internal, project_memory_snapshot, required_string, RpcFailure, RpcResult,
};
use crate::project_command::partial::check_selection;
use aris_core::{project_memory::Actor, Runtime};
use serde_json::{json, Value};

pub(super) fn dispatch(runtime: &Runtime, method: &str, params: &Value) -> RpcResult {
    let invalid = || RpcFailure::invalid_params("请核对项目、版本、保存时间和局部回滚选项");
    let fields = params.as_object().ok_or_else(invalid)?;
    let id = required_string(params, "id")?;
    let updated_at = required_string(params, "updated_at")?;
    let version = params["version"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or_else(|| RpcFailure::invalid_params("请选择完整的历史版本号"))?;
    let store = &runtime.project_memory;
    let entry = match method {
        "projectMemory/previewPartial" if fields.len() == 4 => {
            let workspace = branch_workspace(runtime, params)?;
            let preview = store
                .preview_partial(id, version, updated_at)
                .map_err(internal)?;
            return Ok(json!({"workspace":workspace,"preview":preview}));
        }
        "projectMemory/restorePartial" if fields.len() == 7 => {
            branch_workspace(runtime, params)?;
            let digest = required_string(params, "digest")?;
            let title = params["title"].as_bool().ok_or_else(invalid)?;
            let parts: Vec<usize> =
                serde::Deserialize::deserialize(&params["parts"]).map_err(|_| invalid())?;
            check_selection(digest, title, &parts)
                .map_err(|e| RpcFailure::invalid_params(e.to_string()))?;
            store.restore_partial(
                id,
                version,
                updated_at,
                digest,
                title,
                &parts,
                Actor::user("panel"),
            )
        }
        "projectMemory/rollback" => {
            // Older clients omit workspace. They still have to send exactly
            // the three full-restore fields, with no partial flags.
            if fields.contains_key("workspace") {
                branch_workspace(runtime, params)?;
            }
            if fields.len() != 3 + usize::from(fields.contains_key("workspace")) {
                return Err(invalid());
            }
            store.rollback(id, version, updated_at, Actor::user("panel"))
        }
        _ => return Err(invalid()),
    }
    .map_err(internal)?;
    let mut snapshot = project_memory_snapshot(runtime)
        .map_err(|_| RpcFailure::internal("已完成回滚，最新列表暂时无法读取。请刷新项目记忆。"))?;
    snapshot["entry"] = json!(entry);
    Ok(snapshot)
}
