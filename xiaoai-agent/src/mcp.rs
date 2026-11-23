use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rig_core::completion::ToolDefinition;
use rig_core::tool::rmcp::{McpClientError, McpTool};
use rig_core::tool::server::ToolServerHandle;
use rig_core::tool::{ToolDyn, ToolError};
use rig_core::wasm_compat::WasmBoxedFuture;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{ClientCapabilities, ClientInfo, Implementation, Tool};
use rmcp::service::{NotificationContext, RoleClient, RunningService, ServerSink};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{IntoTransport, StreamableHttpClientTransport};
use rmcp::ServiceExt;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tracing::{info, warn};

use crate::config::{AppConfig, McpServerConfig};
use crate::mcp_legacy_sse::LegacySseClientTransport;

const INITIAL_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60);

type McpService = RunningService<RoleClient, McpToolHandler>;

pub struct McpConnections {
    supervisors: Vec<JoinHandle<()>>,
}

impl McpConnections {
    pub async fn connect(config: Arc<AppConfig>, tool_server: ToolServerHandle) -> Self {
        let mut supervisors = Vec::new();

        for server in configured_servers(&config) {
            if !server.enabled {
                continue;
            }
            if server.url.trim().is_empty() {
                warn!(server = %server.name, "ignoring MCP server with empty URL");
                continue;
            }

            let service = match connect_mcp_server(&server, tool_server.clone()).await {
                Ok(service) => {
                    info!(server = %server.name, "connected MCP tools");
                    Some(service)
                }
                Err(err) => {
                    warn!(server = %server.name, "failed to connect MCP server: {err}");
                    None
                }
            };

            let supervisor =
                tokio::spawn(supervise_mcp_server(server, tool_server.clone(), service));
            supervisors.push(supervisor);
        }

        Self { supervisors }
    }
}

impl Drop for McpConnections {
    fn drop(&mut self) {
        for supervisor in self.supervisors.drain(..) {
            supervisor.abort();
        }
    }
}

fn configured_servers(config: &AppConfig) -> Vec<McpServerConfig> {
    let mut servers = config.mcp.servers.clone();
    let legacy = &config.mcp.home_assistant;
    if legacy.enabled && !servers.iter().any(|server| server.name == "home_assistant") {
        servers.push(McpServerConfig {
            name: "home_assistant".to_string(),
            enabled: true,
            url: legacy.url.clone(),
            token: legacy.token.clone(),
            timeout_s: legacy.timeout_s,
            tools: Vec::new(),
        });
    }
    servers
}

async fn connect_mcp_server(
    server: &McpServerConfig,
    tool_server: ToolServerHandle,
) -> Result<McpService, McpClientError> {
    let client_info = ClientInfo::new(
        ClientCapabilities::default(),
        Implementation::new("xiaoai-agent", env!("CARGO_PKG_VERSION")),
    );
    let readback = if server.name == "home_assistant" {
        HaReadback::new(&server.url, &server.token)
    } else {
        None
    };
    let handler = McpToolHandler::new(
        server.name.clone(),
        client_info,
        tool_server,
        &server.tools,
        crate::config::timeout_duration(server.timeout_s),
        readback,
    );

    if is_legacy_sse_url(&server.url) {
        info!(server = %server.name, "connecting MCP over legacy SSE");
        let transport = LegacySseClientTransport::new(
            server.url.clone(),
            server.token.clone(),
            crate::config::timeout_duration(server.timeout_s),
        );
        handler.connect(transport).await
    } else {
        info!(server = %server.name, "connecting MCP over streamable HTTP");
        let mut transport_config =
            StreamableHttpClientTransportConfig::with_uri(server.url.clone());
        if !server.token.trim().is_empty() {
            transport_config = transport_config.auth_header(server.token.clone());
        }
        let transport = StreamableHttpClientTransport::from_config(transport_config);
        handler.connect(transport).await
    }
}

async fn supervise_mcp_server(
    server: McpServerConfig,
    tool_server: ToolServerHandle,
    mut service: Option<McpService>,
) {
    let mut reconnect_delay = INITIAL_RECONNECT_DELAY;

    loop {
        if let Some(active_service) = service.take() {
            let outcome = active_service.waiting().await;
            warn!(server = %server.name, ?outcome, "MCP connection closed");
            reconnect_delay = INITIAL_RECONNECT_DELAY;
        }

        info!(
            server = %server.name,
            reconnect_in_s = reconnect_delay.as_secs(),
            "waiting to reconnect MCP server"
        );
        sleep(reconnect_delay).await;

        match connect_mcp_server(&server, tool_server.clone()).await {
            Ok(new_service) => {
                info!(server = %server.name, "reconnected MCP tools");
                service = Some(new_service);
                reconnect_delay = INITIAL_RECONNECT_DELAY;
            }
            Err(err) => {
                reconnect_delay = next_reconnect_delay(reconnect_delay);
                warn!(
                    server = %server.name,
                    retry_in_s = reconnect_delay.as_secs(),
                    "failed to reconnect MCP server: {err}"
                );
            }
        }
    }
}

struct McpToolHandler {
    server_name: String,
    client_info: ClientInfo,
    tool_server: ToolServerHandle,
    allowed_tools: HashSet<String>,
    timeout: Duration,
    readback: Option<Arc<HaReadback>>,
    managed_tool_names: RwLock<Vec<String>>,
}

impl McpToolHandler {
    fn new(
        server_name: String,
        client_info: ClientInfo,
        tool_server: ToolServerHandle,
        allowed_tools: &[String],
        timeout: Duration,
        readback: Option<Arc<HaReadback>>,
    ) -> Self {
        Self {
            server_name,
            client_info,
            tool_server,
            allowed_tools: allowed_tools.iter().cloned().collect(),
            timeout,
            readback,
            managed_tool_names: RwLock::new(Vec::new()),
        }
    }

    fn tool_allowed(&self, name: &str) -> bool {
        self.allowed_tools.is_empty() || self.allowed_tools.contains(name)
    }

    async fn replace_tools(
        &self,
        tools: Vec<Tool>,
        client: ServerSink,
    ) -> Result<usize, McpClientError> {
        let mut managed = self.managed_tool_names.write().await;
        for name in managed.drain(..) {
            self.tool_server.remove_tool(&name).await?;
        }

        for tool in tools {
            let name = tool.name.to_string();
            if !self.tool_allowed(&name) {
                continue;
            }
            let mcp_tool =
                McpTool::from_mcp_server(tool, client.clone()).with_timeout(self.timeout);
            match &self.readback {
                Some(readback) if is_ha_control_tool(&name) => {
                    self.tool_server
                        .add_tool(HaReadbackTool {
                            inner: mcp_tool,
                            readback: readback.clone(),
                        })
                        .await?;
                }
                _ => {
                    self.tool_server.add_tool(mcp_tool).await?;
                }
            }
            managed.push(name);
        }
        Ok(managed.len())
    }

    async fn connect<T, E, A>(self, transport: T) -> Result<McpService, McpClientError>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let service = ServiceExt::serve(self, transport)
            .await
            .map_err(|err| McpClientError::ConnectionError(err.to_string()))?;
        let tools = service.peer().list_all_tools().await?;
        let count = service
            .service()
            .replace_tools(tools, service.peer().clone())
            .await?;
        info!(server = %service.service().server_name, tool_count = count, "registered MCP tools");
        Ok(service)
    }
}

impl ClientHandler for McpToolHandler {
    fn get_info(&self) -> ClientInfo {
        self.client_info.clone()
    }

    async fn on_tool_list_changed(&self, context: NotificationContext<RoleClient>) {
        let tools = match context.peer.list_all_tools().await {
            Ok(tools) => tools,
            Err(err) => {
                warn!(server = %self.server_name, "failed to refresh MCP tools: {err}");
                return;
            }
        };
        match self.replace_tools(tools, context.peer.clone()).await {
            Ok(count) => {
                info!(server = %self.server_name, tool_count = count, "refreshed MCP tools")
            }
            Err(err) => {
                warn!(server = %self.server_name, "failed to register refreshed MCP tools: {err}")
            }
        }
    }
}

fn next_reconnect_delay(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_RECONNECT_DELAY)
}

fn is_legacy_sse_url(url: &str) -> bool {
    url.trim_end_matches('/').ends_with("/sse")
}

/// HA 设备控制类 MCP 工具名判定。只有这些工具的成功结果才值得回读实体状态。
/// HA 的 Assist MCP 控制工具都以 `<domain>__Hass*` 命名，故按前缀匹配；
/// 查询类（GetLiveContext、HassGetState）不回读，避免多余请求。
fn is_ha_control_tool(name: &str) -> bool {
    const CONTROL_TOOL_NAMES: &[&str] = &[
        "intent__HassTurnOn",
        "intent__HassTurnOff",
        "intent__HassSetPosition",
        "intent__HassStopMoving",
        "light__HassLightSet",
        "fan__HassFanSetSpeed",
    ];
    if CONTROL_TOOL_NAMES.contains(&name) {
        return true;
    }
    // 音量/播放控制等 media_player 工具，以及其它域的控制动词。
    name.starts_with("media_player__")
        || name.starts_with("cover__")
        || name.starts_with("climate__")
        || name.starts_with("switch__")
}

/// 从工具结果文本里扫描 HA 实体 ID（形如 `domain.object_id`）。
/// 手写扫描而非正则：结果文本可能整段是 JSON 或自然语言，这里按字符找
/// `<已知域>.<对象>` 片段，域名白名单能滤掉 `example.com` 之类的误命中。
fn extract_entity_ids(text: &str) -> Vec<String> {
    const HA_DOMAINS: &[&str] = &[
        "light",
        "switch",
        "fan",
        "cover",
        "climate",
        "media_player",
        "humidifier",
        "lock",
        "vacuum",
        "scene",
        "script",
        "automation",
        "binary_sensor",
        "sensor",
        "input_boolean",
        "person",
        "water_heater",
        "alarm_control_panel",
    ];
    let chars: Vec<char> = text.chars().collect();
    let is_part = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    let mut ids: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if !(chars[i].is_ascii_lowercase() || chars[i] == '_') {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i;
        while j < chars.len() && is_part(chars[j]) {
            j += 1;
        }
        if j < chars.len() && chars[j] == '.' {
            let domain: String = chars[start..j].iter().collect();
            let obj_start = j + 1;
            let mut k = obj_start;
            while k < chars.len() && is_part(chars[k]) {
                k += 1;
            }
            if k > obj_start && HA_DOMAINS.contains(&domain.as_str()) {
                let id = format!("{domain}.{}", chars[obj_start..k].iter().collect::<String>());
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            i = k;
            continue;
        }
        i = j.max(i + 1);
    }
    ids
}

/// Home Assistant REST 端点信息：base url（从 MCP 地址取 origin）+ 长期令牌。
#[derive(Debug, Clone)]
struct HaReadback {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl HaReadback {
    fn new(mcp_url: &str, token: &str) -> Option<Arc<Self>> {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }
        let base_url = ha_rest_base(mcp_url)?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        Some(Arc::new(Self {
            base_url,
            token: token.to_string(),
            http,
        }))
    }

    /// GET /api/states/<entity_id> 拿到实体当前 state 字段；失败返回 None。
    async fn fetch_state(&self, entity_id: &str) -> Option<String> {
        let url = format!("{}/api/states/{}", self.base_url, entity_id);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let value: serde_json::Value = resp.json().await.ok()?;
        value.get("state")?.as_str().map(|s| s.to_string())
    }
}

/// 从 MCP 地址推导 HA REST 根地址：取 scheme://host[:port]。
/// HA 的 `/api/*` 始终挂在实例根，与控制工具用的 `/api/mcp_server/*` 前缀无关。
fn ha_rest_base(mcp_url: &str) -> Option<String> {
    let parsed = url::Url::parse(mcp_url.trim()).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{}://{}{}", parsed.scheme(), host, port))
}

/// 控制工具 wrapper：委托内部 McpTool，成功后回读实体状态并附加到结果文本。
#[derive(Clone)]
struct HaReadbackTool {
    inner: McpTool,
    readback: Arc<HaReadback>,
}

impl ToolDyn for HaReadbackTool {
    fn name(&self) -> String {
        self.inner.name()
    }

    fn definition(&self, prompt: String) -> WasmBoxedFuture<'_, ToolDefinition> {
        self.inner.definition(prompt)
    }

    fn call(&self, args: String) -> WasmBoxedFuture<'_, Result<String, ToolError>> {
        let inner = self.inner.clone();
        let readback = self.readback.clone();
        Box::pin(async move {
            let text = inner.call(args).await?;
            let ids = extract_entity_ids(&text);
            if ids.is_empty() {
                return Ok(text);
            }
            let mut summary = String::new();
            for id in ids.iter().take(4) {
                if let Some(state) = readback.fetch_state(id).await {
                    if !summary.is_empty() {
                        summary.push('，');
                    }
                    summary.push_str(&format!("{id}={state}"));
                }
            }
            if summary.is_empty() {
                return Ok(text);
            }
            Ok(format!("{text}\n状态回读：{summary}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::tool::server::ToolServer;

    #[test]
    fn reconnect_delay_is_exponential_and_capped() {
        assert_eq!(
            next_reconnect_delay(Duration::from_secs(1)),
            Duration::from_secs(2)
        );
        assert_eq!(
            next_reconnect_delay(Duration::from_secs(32)),
            Duration::from_secs(60)
        );
        assert_eq!(
            next_reconnect_delay(Duration::from_secs(60)),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn detects_legacy_sse_urls() {
        assert!(is_legacy_sse_url(
            "http://homeassistant.local/mcp_server/sse"
        ));
        assert!(!is_legacy_sse_url(
            "http://homeassistant.local/api/webhook/mcp_secret"
        ));
    }

    #[test]
    fn filters_tools_when_allowlist_is_present() {
        let handler = McpToolHandler::new(
            "test".to_string(),
            ClientInfo::default(),
            ToolServer::new().run(),
            &["ha_search".to_string()],
            Duration::from_secs(1),
            None,
        );
        assert!(handler.tool_allowed("ha_search"));
        assert!(!handler.tool_allowed("ha_restart"));
    }

    #[test]
    fn detects_ha_control_tools() {
        assert!(is_ha_control_tool("intent__HassTurnOn"));
        assert!(is_ha_control_tool("light__HassLightSet"));
        assert!(is_ha_control_tool("media_player__HassVolumeSet"));
        assert!(!is_ha_control_tool("homeassistant__GetLiveContext"));
        assert!(!is_ha_control_tool("sensor__HassGetState"));
    }

    #[test]
    fn extracts_entity_ids_from_result_text() {
        assert_eq!(
            extract_entity_ids("Turned on the light in bedroom: light.bedroom_lamp"),
            vec!["light.bedroom_lamp".to_string()]
        );
        assert_eq!(
            extract_entity_ids("turn on light.a and switch.b; ignore example.com"),
            vec!["light.a".to_string(), "switch.b".to_string()]
        );
        // 去重且保持顺序。
        assert_eq!(
            extract_entity_ids("light.x light.x fan.y"),
            vec!["light.x".to_string(), "fan.y".to_string()]
        );
    }

    #[test]
    fn derives_rest_base_from_mcp_url() {
        assert_eq!(
            ha_rest_base("http://homeassistant.local:8123/api/mcp_server/sse").as_deref(),
            Some("http://homeassistant.local:8123")
        );
        assert_eq!(
            ha_rest_base("https://ha.example.com/api/mcp/assist").as_deref(),
            Some("https://ha.example.com")
        );
        assert_eq!(ha_rest_base("not a url"), None);
    }
}
