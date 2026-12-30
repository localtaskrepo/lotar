use super::*;
use crate::api_types::{RelationshipAddRequest, RelationshipGraphRequest, RelationshipMutationRequest, RelationshipRepairRequest};
use crate::services::relationships;
use crate::storage::manager::Storage;

const MAX_CROSS_REPO_REFS: usize = 100;

fn storage() -> Result<Storage, HttpResponse> {
    hub::request_resolver()
        .map_or_else(|| TasksDirectoryResolver::resolve_read_only(None, None).map_err(internal_error), Ok)
        .map(|resolver| Storage { root_path: resolver.path })
}

/// The folders a check or graph without a project or task covers on a hub:
/// every served one (DEV-2314). None when one folder answers.
fn every_folder(named: bool) -> Option<Vec<std::path::PathBuf>> {
    hub::unscoped().filter(|_| !named).map(|hub| hub.roots().map(std::path::Path::to_path_buf).collect())
}

fn query_text(req: &HttpRequest, key: &str) -> Result<Option<String>, HttpResponse> {
    req.query
        .get(key)
        .map(|value| {
            let value = value.trim();
            if value.is_empty() { Err(bad_request(format!("{key} must not be blank"))) } else { Ok(value.to_string()) }
        })
        .transpose()
}

fn query_number(req: &HttpRequest, key: &str) -> Result<Option<usize>, HttpResponse> {
    query_text(req, key)?.map(|value| value.parse::<usize>().map_err(|_| bad_request(format!("{key} must be a non-negative integer")))).transpose()
}

/// Task filters go inside `filters`, so their names are unknown here (DEV-2406).
const GRAPH_PARAMS: &[&str] = &["project", "task_id", "depth", "max_nodes", "kinds", "include_isolated", "filters"];

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/relationships/graph", GRAPH_PARAMS, |req| {
        let request = (|| {
            Ok::<_, HttpResponse>(RelationshipGraphRequest {
                project: query_text(req, "project")?,
                task_id: query_text(req, "task_id")?,
                depth: query_number(req, "depth")?,
                max_nodes: query_number(req, "max_nodes")?,
                relationship_kinds: req
                    .query
                    .get("kinds")
                    .map(|raw| {
                        if raw.is_empty() {
                            return Ok(Vec::new());
                        }
                        raw.split(',')
                            .map(|kind| {
                                serde_json::from_value(serde_json::Value::String(kind.to_string()))
                                    .map_err(|_| bad_request(format!("Invalid relationship kind: {kind}")))
                            })
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?,
                include_isolated: req
                    .query
                    .get("include_isolated")
                    .map(|raw| match raw.as_str() {
                        "true" => Ok(true),
                        "false" => Ok(false),
                        _ => Err(bad_request("include_isolated must be true or false".into())),
                    })
                    .transpose()?,
                filters: req
                    .query
                    .get("filters")
                    .map(|raw| serde_json::from_str(raw).map_err(|error| bad_request(format!("Invalid graph filters: {error}"))))
                    .transpose()?
                    .unwrap_or_default(),
            })
        })();
        let mut request = match request {
            Ok(request) => request,
            Err(response) => return response,
        };
        let answer = if let Some(roots) = every_folder(request.project.is_some() || request.task_id.is_some()) {
            relationships::graph_in_folders(&roots, &request)
        } else {
            let storage = match storage() {
                Ok(storage) => storage,
                Err(response) => return response,
            };
            request.project = relationships::named_scope(&storage, request.project);
            relationships::graph(&storage, &request)
        };
        match answer {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_read("/api/relationships/check", &["project"], |req| {
        let project = match query_text(req, "project") {
            Ok(project) => project,
            Err(response) => return response,
        };
        let answer = if let Some(roots) = every_folder(project.is_some()) {
            relationships::check_in_folders(&roots)
        } else {
            let storage = match storage() {
                Ok(storage) => storage,
                Err(response) => return response,
            };
            let project = relationships::named_scope(&storage, project);
            relationships::check(&storage, project.as_deref())
        };
        match answer {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(error) => map_lotar_error(error),
        }
    });

    // Tasks in other repos (DEV-386) for the task panel, read now.
    api_server.register_read("/api/relationships/cross-repo", &["refs", "project"], |req| {
        let refs: Vec<String> =
            req.query.get("refs").map(|raw| raw.split(',').map(str::trim).filter(|value| !value.is_empty()).map(str::to_string).collect()).unwrap_or_default();
        if refs.len() > MAX_CROSS_REPO_REFS {
            return bad_request(format!("refs takes at most {MAX_CROSS_REPO_REFS} references"));
        }
        let storage = match storage() {
            Ok(storage) => storage,
            Err(response) => return response,
        };
        let data: std::collections::BTreeMap<_, _> =
            refs.into_iter().map(|raw| (raw.clone(), crate::services::external_tasks::lookup(&storage.root_path, &raw))).collect();
        ok_json(200, json!({ "data": data }))
    });

    api_server.register_handler("POST", "/api/relationships/mutate", |req| {
        let request: RelationshipMutationRequest = match serde_json::from_slice(&req.body) {
            Ok(request) => request,
            Err(error) => return bad_request(format!("Invalid relationship request: {error}")),
        };
        let storage = match storage() {
            Ok(storage) => storage,
            Err(response) => return response,
        };
        match relationships::mutate(&storage, &request) {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_handler("POST", "/api/relationships/add", |req| {
        let request: RelationshipAddRequest = match serde_json::from_slice(&req.body) {
            Ok(request) => request,
            Err(error) => return bad_request(format!("Invalid relationship request: {error}")),
        };
        let storage = match storage() {
            Ok(storage) => storage,
            Err(response) => return response,
        };
        match relationships::add_links(&storage, &request) {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_handler("POST", "/api/relationships/repair", |req| {
        let mut request: RelationshipRepairRequest = match serde_json::from_slice(&req.body) {
            Ok(request) => request,
            Err(error) => {
                return bad_request(format!("Invalid relationship repair request: {error}"));
            }
        };
        let storage = match storage() {
            Ok(storage) => storage,
            Err(response) => return response,
        };
        request.project = relationships::named_scope(&storage, request.project);
        match relationships::repair(&storage, &request) {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(error) => map_lotar_error(error),
        }
    });
}
