use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    // GET /api/capabilities -> the features this server has, for the UI to show only those (DEV-1214)
    api_server.register_handler("GET", "/api/capabilities", |_req: &HttpRequest| data_json(200, &lotar_agent::capabilities::server()));
}
