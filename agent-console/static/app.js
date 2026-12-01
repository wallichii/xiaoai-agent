'use strict';

const state = {
  values: {},
  meta: null,
  view: 'llm',
  status: null,
  alarms: null,
  alarmError: '',
  lastDeploy: null,
  history: null,
  historyQuery: '',
  historyFrom: '',
  historyTo: '',
  historyPage: 1,
  historyPageSize: 20,
  speakerSettings: null,
  speakers: null,
  connNew: false,
  syslogSource: '/var/log/messages',
  syslogCustom: '',
  syslogQuery: '',
  syslogLines: 500,
  syslogText: '',
  syslogError: '',
  syslogSources: null,
  radioSync: null,
  radioSyncError: '',
  radioSyncBusy: false,
  radioShowSynced: false,
};

const VIEWS = [
  {
    id: 'llm',
    title: '大模型',
    note: 'provider 只决定 base_url 的预设值；显式填写 base_url 可接自建网关。',
    cards: [
      {
        title: '模型接入',
        fields: [
          {
            p: 'llm.provider', l: '厂商预设', t: 'sel',
            opts: [['', '自定义（只填 base_url）'], ['dashscope', '阿里云百炼 / 通义千问'], ['qwen', '千问（DashScope 兼容）'], ['deepseek', 'DeepSeek'],
              ['moonshot', 'Kimi'], ['zhipu', '智谱'], ['ark', '火山方舟'], ['hunyuan', '腾讯混元'],
              ['qianfan', '百度千帆'], ['minimax', 'MiniMax']],
          },
          { p: 'llm.protocol', l: '协议', t: 'sel', opts: [['open_ai_chat', 'OpenAI 兼容'], ['anthropic', 'Anthropic']] },
          { p: 'llm.base_url', l: 'Base URL', t: 'text', hint: '留空使用厂商预设' },
          { p: 'llm.api_key', l: 'API Key', t: 'pass', hint: '支持 ${ENV} 形式的环境变量引用' },
          { p: 'llm.model', l: '模型 ID', t: 'text', list: true },
          { p: 'llm.timeout_s', l: '流式空闲超时（秒）', t: 'num' },
          { p: 'llm.max_tokens', l: '最大输出 tokens', t: 'num' },
          { p: 'llm.temperature', l: 'Temperature', t: 'num' },
        ],
      },
      {
        title: '思考与内置搜索',
        fields: [
          { p: 'llm.thinking.mode', l: '思考模式', t: 'sel', opts: [['disabled', '关闭'], ['auto', '自动'], ['enabled', '开启']] },
          { p: 'llm.thinking.budget_tokens', l: '思考预算 tokens', t: 'num' },
          { p: 'llm.enable_search', l: '启用模型自带联网搜索', t: 'check', hint: '与下方独立 web_search 工具二选一，避免行为冲突' },
        ],
      },
    ],
  },
  {
    id: 'asr',
    title: '语音识别',
    provPath: 'asr.provider',
    provDefault: 'open_ai',
    note: '只需填写当前提供商一组的参数；本地 VAD 负责断句，realtime 系模型的 server_vad 默认关闭，避免麦克风信号被误截断。',
    cards: [{
      title: '识别服务',
      fields: [
        {
          p: 'asr.provider', l: '提供商', t: 'sel',
          opts: [['open_ai', 'OpenAI 兼容（HTTP）'], ['openai_realtime', 'OpenAI Realtime'], ['qwen_realtime', '千问 Realtime'], ['dashscope', 'DashScope HTTP']],
        },
        { t: 'group', l: 'OpenAI 兼容', prov: 'open_ai' },
        { p: 'asr.open_ai.base_url', l: 'Base URL', t: 'text', prov: 'open_ai' },
        { p: 'asr.open_ai.api_key', l: 'API Key', t: 'pass', hint: '留空复用大模型配置里的密钥', prov: 'open_ai' },
        { p: 'asr.open_ai.model', l: '模型', t: 'text', prov: 'open_ai', list: true },
        { p: 'asr.open_ai.language', l: '语言', t: 'text', prov: 'open_ai' },
        { p: 'asr.open_ai.prompt', l: '提示词', t: 'text', prov: 'open_ai' },
        { p: 'asr.open_ai.timeout_s', l: '超时（秒）', t: 'num', prov: 'open_ai' },
        { p: 'asr.open_ai.retries', l: '重试次数', t: 'num', prov: 'open_ai' },
        { t: 'group', l: 'OpenAI Realtime', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.base_url', l: 'Base URL', t: 'text', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.api_key', l: 'API Key', t: 'pass', hint: '留空复用大模型配置里的密钥', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.model', l: '模型', t: 'text', prov: 'openai_realtime', list: true },
        { p: 'asr.openai_realtime.target_sample_rate', l: '上行采样率', t: 'num', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.chunk_ms', l: '分块毫秒', t: 'num', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.timeout_s', l: '超时（秒）', t: 'num', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.retries', l: '重试次数', t: 'num', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.server_vad.enabled', l: '服务端 VAD', t: 'check', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.server_vad.silence_duration_ms', l: '静音判定（毫秒）', t: 'num', prov: 'openai_realtime' },
        { p: 'asr.openai_realtime.server_vad.threshold', l: 'VAD 阈值', t: 'num', prov: 'openai_realtime' },
        { t: 'group', l: '千问 Realtime', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.base_url', l: 'Base URL', t: 'text', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.api_key', l: 'API Key', t: 'pass', hint: '留空复用大模型配置里的密钥', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.model', l: '模型', t: 'text', prov: 'qwen_realtime', list: true },
        { p: 'asr.qwen_realtime.language', l: '语言', t: 'text', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.target_sample_rate', l: '上行采样率', t: 'num', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.timeout_s', l: '超时（秒）', t: 'num', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.retries', l: '重试次数', t: 'num', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.server_vad.enabled', l: '服务端 VAD', t: 'check', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.server_vad.silence_duration_ms', l: '静音判定（毫秒）', t: 'num', prov: 'qwen_realtime' },
        { p: 'asr.qwen_realtime.server_vad.threshold', l: 'VAD 阈值', t: 'num', prov: 'qwen_realtime' },
        { t: 'group', l: 'DashScope HTTP', prov: 'dashscope' },
        { p: 'asr.dashscope.base_url', l: 'Base URL', t: 'text', prov: 'dashscope' },
        { p: 'asr.dashscope.api_key', l: 'API Key', t: 'pass', hint: '留空复用大模型配置里的密钥', prov: 'dashscope' },
        { p: 'asr.dashscope.model', l: '模型', t: 'text', prov: 'dashscope', list: true },
        { p: 'asr.dashscope.language', l: '语言', t: 'text', prov: 'dashscope' },
        { p: 'asr.dashscope.timeout_s', l: '超时（秒）', t: 'num', prov: 'dashscope' },
        { p: 'asr.dashscope.retries', l: '重试次数', t: 'num', prov: 'dashscope' },
      ],
    }],
  },
  {
    id: 'search',
    title: '联网搜索',
    provPath: 'agent.web_search.backend',
    provDefault: 'tavily',
    note: '独立 web_search 工具，供模型在需要实时信息时调用。只需填写当前后端相关的地址参数；API Key、超时、返回条数各后端共用。',
    cards: [{
      title: '搜索后端',
      fields: [
        { p: 'agent.web_search.enabled', l: '启用联网搜索', t: 'check' },
        {
          p: 'agent.web_search.backend', l: '后端', t: 'sel',
          opts: [['tavily', 'Tavily'], ['qwen', '千问'], ['volc', '豆包 / 火山'], ['aliyun', '阿里云 IQS'], ['iqs', '阿里云 IQS（别名）'], ['deepseek', 'DeepSeek']],
        },
        { p: 'agent.web_search.api_key', l: 'API Key', t: 'pass', hint: '千问后端可留空，复用 DashScope 密钥' },
        { p: 'agent.web_search.qwen_model', l: '千问搜索模型', t: 'text', prov: 'qwen' },
        { p: 'agent.web_search.tavily_url', l: 'Tavily 地址', t: 'text', prov: 'tavily' },
        { p: 'agent.web_search.volc_url', l: '豆包搜索地址', t: 'text', prov: 'volc' },
        { p: 'agent.web_search.aliyun_url', l: 'IQS 地址', t: 'text', prov: ['aliyun', 'iqs'] },
        {
          p: 'agent.web_search.aliyun_engine', l: 'IQS 引擎', t: 'sel', prov: ['aliyun', 'iqs'],
          opts: [['Generic', 'Generic'], ['GenericAdvanced', 'GenericAdvanced（收费）'], ['CNLiteBasic', 'CNLiteBasic'],
            ['CNAuto', 'CNAuto'], ['GlobalBasic', 'GlobalBasic'], ['GlobalAdvanced', 'GlobalAdvanced（收费）']],
        },
        { p: 'agent.web_search.deepseek_url', l: 'DeepSeek 搜索地址', t: 'text', prov: 'deepseek' },
        { p: 'agent.web_search.timeout_s', l: '超时（秒）', t: 'num' },
        { p: 'agent.web_search.max_results', l: '返回条数', t: 'num' },
        { p: 'agent.web_search.search_depth', l: '搜索深度', t: 'sel', opts: [['basic', 'basic'], ['advanced', 'advanced']] },
      ],
    }],
  },
  {
    id: 'weather',
    title: '天气与时区',
    note: '和风天气免费版用 devapi.qweather.com，商业版用 api.qweather.com。',
    cards: [{
      title: '地理位置与天气',
      fields: [
        { p: 'agent.timezone', l: '时区', t: 'text', hint: 'Asia/Shanghai；闹钟时间按此时区换算' },
        { p: 'agent.weather.qweather_url', l: '和风天气地址', t: 'text' },
        { p: 'agent.weather.default_location', l: '默认城市', t: 'text' },
        { p: 'agent.weather.ip_lookup_url', l: 'IP 定位服务', t: 'text' },
        { p: 'agent.weather.timeout_s', l: '超时（秒）', t: 'num' },
      ],
    }, {
      title: 'JWT 认证（可选）',
      hint: '使用 JWT 时需要，API Key 方式可留空',
      fields: [
        { p: 'agent.weather.jwt_kid', l: 'kid', t: 'text' },
        { p: 'agent.weather.jwt_iss', l: 'iss', t: 'text' },
        { p: 'agent.weather.jwt_sub', l: 'sub', t: 'text' },
        { p: 'agent.weather.jwt_key_path', l: '私钥路径', t: 'text' },
        { p: 'agent.weather.jwt_ttl_s', l: '有效期（秒）', t: 'num' },
      ],
    }],
  },
  {
    id: 'mcp',
    title: 'MCP 服务',
    note: '启用 Home Assistant 等 MCP 服务后，模型可以直接控制米家设备。',
    cards: [
      { title: '通用 MCP 服务', custom: 'mcp', hint: '只暴露设备控制类工具' },
      {
        title: 'Home Assistant（旧版单服务配置）',
        fields: [
          { p: 'mcp.home_assistant.enabled', l: '启用', t: 'check' },
          { p: 'mcp.home_assistant.url', l: '地址', t: 'text', hint: '例如 http://ha.local:8123/mcp_server/sse' },
          { p: 'mcp.home_assistant.token', l: '长期访问令牌', t: 'pass' },
          { p: 'mcp.home_assistant.timeout_s', l: '超时（秒）', t: 'num' },
        ],
      },
    ],
  },
  {
    id: 'music',
    title: '音乐',
    provPath: 'music.provider',
    provDefault: 'navidrome',
    note: '音乐服务运行在音箱外的自建 API 上，这里只填地址和账号；只需填写当前提供商一组的参数。',
    cards: [{
      title: '播放器',
      fields: [
        { p: 'music.enabled', l: '启用音乐', t: 'check' },
        { p: 'music.provider', l: '默认提供商', t: 'sel', opts: [['navidrome', 'Navidrome'], ['netease', '网易云'], ['qq', 'QQ 音乐']] },
        { p: 'music.interruption.mode', l: '播放中断方式', t: 'sel', opts: [['pause', '暂停'], ['stop', '停止']] },
        { t: 'group', l: '网易云', prov: 'netease' },
        { p: 'music.netease.api_base_url', l: 'API 地址', t: 'text', prov: 'netease' },
        { p: 'music.netease.login_mode', l: '登录方式', t: 'sel', prov: 'netease', opts: [['captcha', '验证码'], ['phone', '手机号'], ['qr', '扫码']] },
        { p: 'music.netease.account', l: '账号', t: 'text', prov: 'netease' },
        { p: 'music.netease.phone', l: '手机号', t: 'text', prov: 'netease' },
        { p: 'music.netease.password', l: '密码', t: 'pass', prov: 'netease' },
        { p: 'music.netease.md5_password', l: 'MD5 密码', t: 'pass', prov: 'netease' },
        { p: 'music.netease.default_level', l: '音质', t: 'sel', prov: 'netease', opts: [['standard', '标准'], ['higher', '较高'], ['exhigh', '极高'], ['lossless', '无损']] },
        { p: 'music.netease.timeout_s', l: '超时（秒）', t: 'num', prov: 'netease' },
        { p: 'music.netease.login_on_start', l: '启动时登录', t: 'check', prov: 'netease' },
        { t: 'group', l: 'Navidrome', prov: 'navidrome' },
        { p: 'music.navidrome.base_url', l: '地址', t: 'text', prov: 'navidrome' },
        { p: 'music.navidrome.username', l: '用户名', t: 'text', prov: 'navidrome' },
        { p: 'music.navidrome.password', l: '密码', t: 'pass', prov: 'navidrome' },
        { p: 'music.navidrome.api_version', l: 'API 版本', t: 'text', prov: 'navidrome' },
        { p: 'music.navidrome.timeout_s', l: '超时（秒）', t: 'num', prov: 'navidrome' },
        { t: 'group', l: 'QQ 音乐', prov: 'qq' },
        { p: 'music.qq.api_base_url', l: 'API 地址', t: 'text', prov: 'qq' },
        { p: 'music.qq.session', l: '会话 token', t: 'pass', prov: 'qq' },
        { p: 'music.qq.quality', l: '音质', t: 'sel', prov: 'qq', opts: [['m4a', 'm4a'], ['128', '128'], ['320', '320'], ['flac', 'flac'], ['ape', 'ape'], ['best', 'best']] },
        { p: 'music.qq.timeout_s', l: '超时（秒）', t: 'num', prov: 'qq' },
      ],
    }],
  },
  {
    id: 'radio',
    title: '电台',
    note: '维护电台直播频道。next_radio_station 按下面列表顺序循环换台，调整顺序即调整换台路径；修改后点右上角「保存并部署」生效。',
    cards: [
      {
        title: '电台设置',
        fields: [
          { p: 'radio.enabled', l: '启用电台', t: 'check' },
          { p: 'radio.timeout_s', l: '开播探测超时（秒）', t: 'num', hint: '播放前检查流地址可达性的超时' },
        ],
      },
      {
        title: '目录订阅',
        custom: 'radiosubs',
        hint: '每个来源定时从 radio-browser（国家代码 + 可选标签）抓取目录、探活清洗后整体替换该来源的订阅频道；手动频道与其它来源互不影响',
      },
      { title: '频道列表', custom: 'radio', hint: '名称里带上「FM97.4」这类频率即可用语音点频率' },
    ],
  },
  {
    id: 'shortcut',
    title: '快捷',
    note: '高频播控口令（停止播放 / 暂停 / 继续播放 / 下一首 / 切歌 / 换台 / 关闭电台等）整句精确匹配后直接执行播控，跳过大模型，响应从秒级降到毫秒级。未命中的句子照常交给模型处理。',
    cards: [
      {
        title: '快捷命令',
        fields: [
          { p: 'shortcut.enabled', l: '启用快捷命令', t: 'check', hint: '关闭后所有语音都交给大模型决策' },
        ],
      },
    ],
  },
  {
    id: 'airplay',
    title: 'AirPlay',
    note: '把音箱暴露为 AirPlay 接收端，输出走本机声卡。',
    cards: [{
      title: '接收端',
      fields: [
        { p: 'airplay.enabled', l: '启用 AirPlay', t: 'check' },
        { p: 'airplay.name', l: '显示名称', t: 'text' },
        { p: 'airplay.port', l: '端口', t: 'num' },
        { p: 'airplay.password', l: '访问密码', t: 'pass' },
        { p: 'airplay.hwaddr', l: 'MAC 地址', t: 'text' },
        { t: 'group', l: '输出' },
        { p: 'airplay.output.backend', l: '后端', t: 'text' },
        { p: 'airplay.output.aplay_path', l: 'aplay 路径', t: 'text' },
        { p: 'airplay.output.device', l: '设备', t: 'text' },
        { p: 'airplay.output.format', l: '格式', t: 'text' },
        { t: 'group', l: '打断策略' },
        { p: 'airplay.interruption.mode', l: '模式', t: 'sel', opts: [['pause', '暂停'], ['duck', '闪避']] },
        { p: 'airplay.interruption.duck_gain', l: '闪避音量增益', t: 'num' },
      ],
    }],
  },
  {
    id: 'alarms',
    title: '闹钟',
    note: '闹钟由音箱上的 alarmd 负责响铃，这里只是远程管理，不依赖 agent 进程。',
    custom: 'alarms',
  },
  {
    id: 'history',
    title: '问答历史',
    note: '从音箱 agent 日志里同步用户问题与回答，保存在 NAS 卷，音箱重启后仍可查询。',
    custom: 'history',
  },
  {
    id: 'syslog',
    title: '固件日志',
    note: '通过 SSH 只读查看音箱的固件 syslog 与 agent 运行日志，支持关键词过滤和导出。/var/log 在 tmpfs 上，重启即清空；固件归档在 /data/log（syslog-ng 每 5 分钟检查，超 1MB 轮转为 messages.N.gz，总占用约 2MB 封顶）。本项目的 agent/TTS/启动器日志按一周轮转成同目录的 .gz，各保留 4 份，另有体积兜底上限。',
    custom: 'syslog',
  },
  {
    id: 'conn',
    title: '设备连接',
    note: '音箱的 SSH 连接参数与设备路径。保存后立即生效，并持久化在 NAS 卷的 /data/speaker.json（权限 600）。',
    custom: 'conn',
  },
  {
    id: 'firmware',
    title: '固件部署',
    note: '上传 xiaoai-agent.gz 固件镜像，保存到 NAS 后推送到音箱并重启 agent；失败会自动回滚上一版。',
    custom: 'firmware',
  },
  {
    id: 'deploy',
    title: '部署',
    note: '把 NAS 上的 agent.yaml 推送到音箱并重启 agent，失败会自动回滚上一版。',
    custom: 'deploy',
  },
  {
    id: 'advanced',
    title: '高级',
    note: '运行时与本地采集调参可直接修改；device 属于固件绑定值，只读展示。采集阈值越高越不易误触发，静音判定越短断句越快。',
    cards: [{
      title: '运行时',
      fields: [
        { p: 'runtime.speech_socket', l: '语音 socket 路径', t: 'text' },
        { p: 'runtime.session_idle_timeout_s', l: '会话空闲重置（秒）', t: 'num' },
      ],
    }, {
      title: '本地采集调参',
      hint: '唤醒盲窗屏蔽应答音回灌；VAD 阈值/静音判定控制断句',
      fields: [
        { p: 'capture.wake_guard_ms', l: '唤醒盲窗（毫秒）', t: 'num', hint: '唤醒后丢弃的音频时长，屏蔽原生应答音回灌' },
        { p: 'capture.threshold', l: 'VAD 能量阈值', t: 'num', hint: '本地断句判定，越大越不易误触发' },
        { p: 'capture.silence_ms', l: '静音判定（毫秒）', t: 'num', hint: '连续静音多久判定说完，越短响应越快' },
      ],
    }, { title: 'device（只读）', custom: 'readonly' }],
  },
];

function $(id) { return document.getElementById(id); }

function esc(value) {
  return String(value == null ? '' : value)
    .replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function getPath(obj, path) {
  return path.split('.').reduce((cur, key) => (cur == null ? undefined : cur[key]), obj);
}

function setPath(obj, path, value) {
  const keys = path.split('.');
  let cursor = obj;
  for (const key of keys.slice(0, -1)) {
    if (typeof cursor[key] !== 'object' || cursor[key] === null) cursor[key] = {};
    cursor = cursor[key];
  }
  cursor[keys[keys.length - 1]] = value;
}

async function api(path, options = {}) {
  const response = await fetch(path, {
    headers: { 'Content-Type': 'application/json' },
    ...options,
  });
  const text = await response.text();
  let data;
  try { data = text ? JSON.parse(text) : {}; } catch { data = { error: text }; }
  if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
  return data;
}

function toast(message, kind = '') {
  const node = $('toast');
  node.textContent = message;
  node.className = `toast ${kind}`;
  node.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => { node.hidden = true; }, 3200);
}

function renderNav() {
  $('nav').innerHTML = VIEWS.map(view =>
    `<button type="button" data-view="${view.id}" class="${view.id === state.view ? 'active' : ''}">${view.title}</button>`
  ).join('');
  $('nav').querySelectorAll('button').forEach(button => {
    button.addEventListener('click', () => switchView(button.dataset.view));
  });
}

function switchView(id) {
  state.view = id;
  renderNav();
  if (id === 'alarms') loadAlarms();
  if (id === 'radio') loadRadioSync();
  renderPanel();
  window.scrollTo({ top: 0, behavior: 'smooth' });
}

function provMatch(field) {
  // prov 标记的字段只在选中对应提供商/后端时渲染；prov 可以是字符串或数组。
  if (!field.prov) return true;
  const view = VIEWS.find(item => item.id === state.view);
  if (!view || !view.provPath) return true;
  const current = String(getPath(state.values, view.provPath) || '') || (view.provDefault || '');
  return Array.isArray(field.prov) ? field.prov.includes(current) : field.prov === current;
}

function fieldHtml(field) {
  if (!provMatch(field)) return '';
  if (field.t === 'group') {
    return `<div class="group-title">${esc(field.l)}</div>`;
  }
  const value = getPath(state.values, field.p);
  const label = esc(field.l);
  const hint = field.hint ? `<span class="sub">${esc(field.hint)}</span>` : '';
  if (field.t === 'check') {
    return `<div class="field">
      <label>${label}</label>
      <div class="toggle"><input type="checkbox" data-path="${field.p}" data-kind="bool" ${value ? 'checked' : ''}><span>${value ? '已启用' : '未启用'}</span></div>
      ${hint}
    </div>`;
  }
  if (field.t === 'sel') {
    let opts = field.opts.slice();
    const current = value == null ? '' : String(value);
    if (!opts.some(([key]) => key === current)) opts = [[current, `${current || '（空）'}（当前值）`], ...opts];
    const options = opts.map(([key, text]) =>
      `<option value="${esc(key)}" ${key === current ? 'selected' : ''}>${esc(text)}</option>`).join('');
    return `<div class="field"><label>${label}</label>
      <select data-path="${field.p}" data-kind="text">${options}</select>${hint}</div>`;
  }
  const inputType = { pass: 'password', num: 'number', text: 'text' }[field.t] || 'text';
  const attrs = field.t === 'num' ? 'step="any"' : '';
  const shown = value == null ? '' : value;
  // 带 list 标记的模型字段额外提供「拉取列表」，避免手拼模型名。
  if (field.list) {
    return `<div class="field"><label>${label}</label>
      <div class="inline-row">
        <input type="text" data-path="${field.p}" data-kind="text" value="${esc(shown)}" autocomplete="off" spellcheck="false">
        <button type="button" class="ghost" data-fetch-for="${field.p}">拉取列表</button>
      </div>
      <select data-pick-for="${field.p}" hidden></select>
      ${hint}</div>`;
  }
  return `<div class="field"><label>${label}</label>
    <input type="${inputType}" ${attrs} data-path="${field.p}" data-kind="${field.t}" value="${esc(shown)}" autocomplete="off" spellcheck="false">
    ${hint}</div>`;
}

function cardHtml(card) {
  let body;
  if (card.custom === 'mcp') body = mcpEditorHtml();
  else if (card.custom === 'radio') body = radioEditorHtml();
  else if (card.custom === 'radiosubs') body = `<div id="radioSubsBox">${radioSubsHtml()}</div>`;
  else if (card.custom === 'readonly') body = readonlyHtml();
  else body = `<div class="grid">${card.fields.map(fieldHtml).join('')}</div>`;
  const hint = card.hint ? `<span class="hint">${esc(card.hint)}</span>` : '';
  return `<div class="card"><h3>${esc(card.title)}${hint}</h3>${body}</div>`;
}

function renderPanel() {
  const view = VIEWS.find(item => item.id === state.view);
  if (view.custom === 'alarms') { renderAlarms(view); return; }
  if (view.custom === 'conn') { renderConn(view); return; }
  if (view.custom === 'history') { renderHistory(view); return; }
  if (view.custom === 'syslog') { renderSyslog(view); return; }
  if (view.custom === 'firmware') { renderFirmware(view); return; }
  if (view.custom === 'deploy') { renderDeploy(view); return; }
  const header = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note || '')}</p>`;
  $('panel').innerHTML = header + view.cards.map(cardHtml).join('');
  bindForm();
}

function bindForm() {
  const panel = $('panel');
  // 当前视图的提供商/后端字段；切换它要重渲染整页，只显示对应分组。
  const provPath = (VIEWS.find(item => item.id === state.view) || {}).provPath;
  panel.querySelectorAll('input[data-path], select[data-path]').forEach(input => {
    const handler = () => {
      const path = input.dataset.path;
      const kind = input.dataset.kind;
      if (kind === 'bool') {
        setPath(state.values, path, input.checked);
        const text = input.parentElement.querySelector('span');
        if (text) text.textContent = input.checked ? '已启用' : '未启用';
      } else if (kind === 'num') {
        if (input.value.trim() === '') return;
        setPath(state.values, path, Number(input.value));
      } else {
        setPath(state.values, path, input.value);
      }
      if (provPath && path === provPath) renderPanel();
    };
    input.addEventListener('input', handler);
    input.addEventListener('change', handler);
  });

  panel.querySelectorAll('[data-mcp-index]').forEach(input => {
    const handler = () => {
      const servers = (state.values.mcp ||= {}).servers || [];
      const server = servers[Number(input.dataset.mcpIndex)] || {};
      if (input.dataset.mcpKey === 'enabled') server.enabled = input.checked;
      else if (input.dataset.mcpKey === 'timeout_s') server.timeout_s = Number(input.value) || 0;
      else if (input.dataset.mcpKey === 'tools') server.tools = input.value.split(',').map(item => item.trim()).filter(Boolean);
      else server[input.dataset.mcpKey] = input.value;
      state.values.mcp.servers = servers;
    };
    input.addEventListener('input', handler);
    input.addEventListener('change', handler);
  });

  panel.querySelectorAll('[data-mcp-remove]').forEach(button => {
    button.addEventListener('click', () => {
      const servers = (state.values.mcp || {}).servers || [];
      servers.splice(Number(button.dataset.mcpRemove), 1);
      state.values.mcp.servers = servers;
      renderPanel();
    });
  });

  const add = panel.querySelector('[data-mcp-add]');
  if (add) {
    add.addEventListener('click', () => {
      const servers = (state.values.mcp ||= {}).servers || [];
      servers.push({ name: 'mcp', enabled: false, url: '', token: '', timeout_s: 10, tools: [] });
      state.values.mcp.servers = servers;
      renderPanel();
    });
  }

  panel.querySelectorAll('[data-radio-index]').forEach(input => {
    const handler = () => {
      const station = radioStations()[Number(input.dataset.radioIndex)];
      if (station) station[input.dataset.radioKey] = input.value;
    };
    input.addEventListener('input', handler);
    input.addEventListener('change', handler);
  });

  panel.querySelectorAll('[data-radio-remove]').forEach(button => {
    button.addEventListener('click', () => {
      radioStations().splice(Number(button.dataset.radioRemove), 1);
      renderPanel();
    });
  });

  // 换台顺序即数组顺序，上移/下移直接交换相邻频道。
  const moveRadio = (from, to) => {
    const stations = radioStations();
    if (to < 0 || to >= stations.length) return;
    const [station] = stations.splice(from, 1);
    stations.splice(to, 0, station);
    renderPanel();
  };
  panel.querySelectorAll('[data-radio-up]').forEach(button => {
    const index = Number(button.dataset.radioUp);
    button.addEventListener('click', () => moveRadio(index, index - 1));
  });
  panel.querySelectorAll('[data-radio-down]').forEach(button => {
    const index = Number(button.dataset.radioDown);
    button.addEventListener('click', () => moveRadio(index, index + 1));
  });

  const radioAdd = panel.querySelector('[data-radio-add]');
  if (radioAdd) {
    radioAdd.addEventListener('click', () => {
      radioStations().push({ name: '', url: '', genre: '', region: '' });
      renderPanel();
    });
  }

  const radioExport = panel.querySelector('[data-radio-export]');
  if (radioExport) radioExport.addEventListener('click', exportRadioStations);

  const radioImport = panel.querySelector('[data-radio-import]');
  const radioFile = panel.querySelector('#radioImportFile');
  if (radioImport && radioFile) {
    radioImport.addEventListener('click', () => radioFile.click());
    radioFile.addEventListener('change', () => importRadioStations(radioFile));
  }

  const radioExpand = panel.querySelector('[data-radio-expand-synced]');
  if (radioExpand) {
    radioExpand.addEventListener('click', () => {
      state.radioShowSynced = !state.radioShowSynced;
      renderPanel();
    });
  }

  bindRadioSubsControls(panel);

  panel.querySelectorAll('[data-fetch-for]').forEach(button => {
    button.addEventListener('click', () => fetchModelList(button.dataset.fetchFor, button));
  });
  panel.querySelectorAll('[data-pick-for]').forEach(picker => {
    picker.addEventListener('change', () => {
      const path = picker.dataset.pickFor;
      const input = panel.querySelector(`input[data-path="${path}"]`);
      if (!input || !picker.value) return;
      input.value = picker.value;
      setPath(state.values, path, picker.value);
    });
  });
}

/// 用该字段同组配置的 Base URL / Key 调服务商的 /models，填充下方下拉列表。
async function fetchModelList(path, button) {
  const prefix = path.replace(/\.model$/, '');
  const original = button.textContent;
  button.disabled = true;
  button.textContent = '拉取中…';
  // 千问 / DashScope 的 ASR 没填 Base URL 时，回落到 DashScope 兼容模式的预设。
  const providerFallback = { 'asr.qwen_realtime': 'dashscope', 'asr.dashscope': 'dashscope' };
  try {
    const data = await api('/api/models', {
      method: 'POST',
      body: JSON.stringify({
        provider: prefix === 'llm'
          ? (getPath(state.values, 'llm.provider') || '')
          : (providerFallback[prefix] || ''),
        base_url: getPath(state.values, `${prefix}.base_url`) || '',
        api_key: getPath(state.values, `${prefix}.api_key`) || '',
        protocol: prefix === 'llm' ? (getPath(state.values, 'llm.protocol') || 'open_ai_chat') : 'open_ai_chat',
      }),
    });
    const picker = $('panel').querySelector(`select[data-pick-for="${path}"]`);
    if (!picker) return;
    picker.innerHTML = data.models
      .map(id => `<option value="${esc(id)}">${esc(id)}</option>`)
      .join('');
    picker.hidden = data.models.length === 0;
    picker.selectedIndex = 0;
    toast(`已拉取 ${data.models.length} 个模型，点下方下拉框选择`, 'ok');
  } catch (error) {
    toast(error.message, 'bad');
  } finally {
    button.disabled = false;
    button.textContent = original;
  }
}

function mcpEditorHtml() {
  const servers = (getPath(state.values, 'mcp.servers')) || [];
  const rows = servers.map((server, index) => `
    <div class="server-row">
      <div class="field"><label>名称</label><input type="text" data-mcp-index="${index}" data-mcp-key="name" value="${esc(server.name)}"></div>
      <div class="field"><label>启用</label><div class="toggle"><input type="checkbox" data-mcp-index="${index}" data-mcp-key="enabled" ${server.enabled ? 'checked' : ''}></div></div>
      <div class="field"><label>地址</label><input type="text" data-mcp-index="${index}" data-mcp-key="url" value="${esc(server.url)}"></div>
      <div class="field"><label>令牌</label><input type="password" data-mcp-index="${index}" data-mcp-key="token" value="${esc(server.token)}"></div>
      <div class="field"><label>超时（秒）</label><input type="number" data-mcp-index="${index}" data-mcp-key="timeout_s" value="${esc(server.timeout_s)}"></div>
      <button type="button" class="danger" data-mcp-remove="${index}">删除</button>
      <div class="field" style="grid-column: 1 / -1"><label>工具白名单（逗号分隔，留空表示全部）</label>
        <input type="text" data-mcp-index="${index}" data-mcp-key="tools" value="${esc((server.tools || []).join(', '))}"></div>
    </div>`).join('');
  return `<div class="grid">${rows || '<div class="empty">还没有 MCP 服务</div>'}</div>
    <button type="button" class="ghost" data-mcp-add>新增 MCP 服务</button>`;
}

function radioStations() {
  return ((state.values.radio ||= {}).stations ||= []);
}

function radioEditorHtml() {
  const stations = getPath(state.values, 'radio.stations') || [];
  const entries = stations.map((station, index) => ({ station, index }));
  const manual = entries.filter(item => !item.station.synced);
  const synced = entries.filter(item => item.station.synced);
  const shown = state.radioShowSynced ? entries : manual;
  const rows = shown.map(({ station, index }) => `
    <div class="station-row">
      <div class="field"><label>名称${station.synced ? ` <span class="muted">[订阅${station.source ? '·' + esc(station.source) : ''}]</span>` : ''}</label><input type="text" data-radio-index="${index}" data-radio-key="name" value="${esc(station.name || '')}" placeholder="中国之声 / Music Radio FM97.4"></div>
      <div class="field"><label>流地址</label><input type="text" data-radio-index="${index}" data-radio-key="url" value="${esc(station.url || '')}" placeholder="http://.../stream.m3u8"></div>
      <div class="field"><label>流派</label><input type="text" data-radio-index="${index}" data-radio-key="genre" value="${esc(station.genre || '')}" placeholder="news / music"></div>
      <div class="field"><label>地区</label><input type="text" data-radio-index="${index}" data-radio-key="region" value="${esc(station.region || '')}" placeholder="national / 北京"></div>
      <div class="row-actions">
        <button type="button" class="ghost" data-radio-up="${index}" title="上移" ${index === 0 || station.synced ? 'disabled' : ''}>↑</button>
        <button type="button" class="ghost" data-radio-down="${index}" title="下移" ${index === stations.length - 1 || station.synced ? 'disabled' : ''}>↓</button>
        <button type="button" class="danger" data-radio-remove="${index}" ${station.synced ? 'disabled title="订阅频道由同步任务维护"' : ''}>删除</button>
      </div>
    </div>`).join('');
  const toggle = synced.length ? `<div class="inline-row" style="margin:8px 0">
      <button type="button" class="ghost" data-radio-expand-synced>${state.radioShowSynced ? '收起订阅频道' : `展开订阅频道（${synced.length}）`}</button>
      <span class="hint">订阅频道由同步任务整体维护，这里的编辑会在下次同步被覆盖</span>
    </div>` : '';
  return `<div class="inline-row" style="margin-bottom:12px">
      <button type="button" class="ghost" data-radio-add>新增频道</button>
      <button type="button" class="ghost" data-radio-import>导入文件</button>
      <button type="button" class="ghost" data-radio-export ${stations.length ? '' : 'disabled'}>导出 JSON</button>
      <input type="file" id="radioImportFile" accept=".json,.txt,.list" hidden>
      <span class="hint">导入支持导出的 JSON，或每行「名称,地址」的文本（# 开头为注释）</span>
    </div>
    ${toggle}
    ${rows || `<div class="empty">${synced.length ? `手动频道为空，当前共 ${synced.length} 个订阅频道` : '还没有电台频道，点「新增频道」「导入文件」或启用目录订阅'}</div>`}`;
}

function radioSubscriptions() {
  if (!state.values.radio || typeof state.values.radio !== 'object') state.values.radio = {};
  if (!Array.isArray(state.values.radio.subscriptions)) state.values.radio.subscriptions = [];
  return state.values.radio.subscriptions;
}

function radioSubsHtml() {
  const subs = radioSubscriptions();
  const st = state.radioSync;
  const busy = Boolean(st && st.running);
  const rows = subs.map((sub, index) => {
    const s = st && (st.sources || []).find(item => item.name === sub.name);
    let status;
    if (!st) status = state.radioSyncError ? `读取订阅状态失败：${state.radioSyncError}` : '正在读取订阅状态…';
    else if (s && s.running) status = '正在同步：抓取 → 探活 → 清洗 → 部署…';
    else if (s && s.last_run) status = `上次 ${s.last_run} ${s.last_ok ? '成功' : '失败'}：${s.last_message || '—'}｜下次 ${s.next_run || '—'}｜当前 ${s.station_count} 台`;
    else if (s) status = `尚未运行过（${s.next_run || '—'}）`;
    else status = sub.name ? '新来源：调度只认已保存配置，点「同步」可按当前表单立即试跑' : '来源名称不能为空';
    return `<div class="station-row" style="margin-bottom:4px">
      <div class="field"><label>来源名称</label><input type="text" data-sub-index="${index}" data-sub-key="name" value="${esc(sub.name || '')}" placeholder="全国电台 / 交通频率"></div>
      <div class="field"><label>国家代码</label><input type="text" data-sub-index="${index}" data-sub-key="country" value="${esc(sub.country || 'CN')}" placeholder="CN"></div>
      <div class="field"><label>标签过滤</label><input type="text" data-sub-index="${index}" data-sub-key="tag" value="${esc(sub.tag || '')}" placeholder="留空不过滤；如 news"></div>
      <div class="field"><label>周期（小时）</label><input type="number" data-sub-index="${index}" data-sub-key="interval_hours" value="${sub.interval_hours ?? 24}" min="1" step="1"></div>
      <div class="field"><label>候选上限</label><input type="number" data-sub-index="${index}" data-sub-key="limit" value="${sub.limit ?? 400}" min="1" max="500" step="1"></div>
      <div class="field"><label>启用</label><input type="checkbox" data-sub-toggle="${index}" ${sub.enabled ? 'checked' : ''}></div>
      <div class="row-actions">
        <button type="button" class="ghost" data-sub-sync="${index}" ${busy ? 'disabled' : ''} title="按当前表单内容立即同步一次">同步</button>
        <button type="button" class="danger" data-sub-remove="${index}">删除</button>
      </div>
    </div>
    <div class="muted" style="margin:0 0 10px">${esc(status)}</div>`;
  }).join('');
  const summary = st ? `手动频道 ${st.manual_stations} · 订阅频道 ${st.synced_stations}` : '';
  return `<div class="inline-row" style="margin-bottom:10px">
      <button type="button" class="ghost" data-sub-add>新增来源</button>
      <button type="button" class="ghost" data-sub-sync-all ${busy || subs.length === 0 ? 'disabled' : ''}>${busy ? `「${st.running}」同步中…` : '立即同步全部已启用'}</button>
      <span class="hint">${esc(summary)}</span>
    </div>
    ${rows || '<div class="empty">还没有订阅来源，点「新增来源」</div>'}`;
}

function updateRadioSubsBox() {
  const box = $('radioSubsBox');
  if (!box) return;
  box.innerHTML = radioSubsHtml();
  bindRadioSubsControls(box);
}

function bindRadioSubsControls(root) {
  root.querySelectorAll('[data-sub-index]').forEach(input => input.addEventListener('change', () => {
    const sub = radioSubscriptions()[Number(input.dataset.subIndex)];
    if (!sub) return;
    const key = input.dataset.subKey;
    if (key === 'interval_hours' || key === 'limit') {
      let value = Number(input.value) || (key === 'limit' ? 400 : 24);
      if (key === 'limit') value = Math.min(500, Math.max(1, value));
      else value = Math.max(1, value);
      sub[key] = value;
    } else {
      sub[key] = input.value.trim();
    }
  }));
  root.querySelectorAll('[data-sub-toggle]').forEach(box => box.addEventListener('change', () => {
    const sub = radioSubscriptions()[Number(box.dataset.subToggle)];
    if (sub) sub.enabled = box.checked;
  }));
  root.querySelectorAll('[data-sub-sync]').forEach(btn => btn.addEventListener('click', () => {
    const sub = radioSubscriptions()[Number(btn.dataset.subSync)];
    if (sub) triggerRadioSync(sub);
  }));
  const add = root.querySelector('[data-sub-add]');
  if (add) add.addEventListener('click', () => {
    radioSubscriptions().push({ name: '', country: 'CN', tag: '', enabled: true, interval_hours: 24, limit: 400 });
    renderPanel();
  });
  root.querySelectorAll('[data-sub-remove]').forEach(btn => btn.addEventListener('click', () => {
    radioSubscriptions().splice(Number(btn.dataset.subRemove), 1);
    renderPanel();
  }));
  const syncAll = root.querySelector('[data-sub-sync-all]');
  if (syncAll) syncAll.addEventListener('click', () => triggerRadioSync(null));
}

async function loadRadioSync() {
  try {
    state.radioSync = await api('/api/radio/sync');
    state.radioSyncError = '';
  } catch (error) {
    state.radioSyncError = error.message;
  }
  updateRadioSubsBox();
}

async function triggerRadioSync(sub) {
  if (state.radioSyncBusy) return;
  state.radioSyncBusy = true;
  updateRadioSubsBox();
  let started = false;
  try {
    const body = sub ? JSON.stringify({ subscription: { ...sub } }) : '{}';
    const result = await api('/api/radio/sync', { method: 'POST', body });
    if (result && result.ok === false) toast(result.error || '无法启动同步', 'bad');
    else {
      started = true;
      toast(`已启动同步：${(result.sources || []).join('、') || '已启用来源'}`, 'ok');
    }
  } catch (error) {
    toast(`同步请求失败：${error.message}`, 'bad');
  }
  state.radioSyncBusy = false;
  await loadRadioSync();
  if (!started) return;
  let sawRunning = Boolean(state.radioSync && state.radioSync.running);
  let ticks = 0;
  const timer = setInterval(async () => {
    ticks += 1;
    await loadRadioSync();
    const running = Boolean(state.radioSync && state.radioSync.running);
    if (running) sawRunning = true;
    if (ticks >= 90 || (sawRunning && !running)) {
      clearInterval(timer);
      // 同步结束后 NAS 配置已更新，重新拉取以展示新的订阅频道。
      if (sawRunning) await loadConfig(true, false);
    }
  }, 4000);
}

/// 把任意来源的对象列表规整成 RadioStation 形状；缺名称时用地址兜底，无地址丢弃。
function normalizeRadioStations(list) {
  return (Array.isArray(list) ? list : [])
    .map(item => ({
      name: String(item.name || item.channel || '').trim(),
      url: String(item.url || item.stream || '').trim(),
      genre: String(item.genre || '').trim(),
      region: String(item.region || '').trim(),
    }))
    .filter(station => station.url)
    .map(station => ({ ...station, name: station.name || station.url }));
}

function parseRadioLines(text) {
  return text.split('\n')
    .map(line => line.trim())
    .filter(line => line && !line.startsWith('#'))
    .map(line => {
      const parts = line.split(/[,|\t]/).map(part => part.trim());
      return parts.length >= 2
        ? { name: parts[0], url: parts[1] }
        : { name: parts[0], url: parts[0] };
    })
    .filter(station => /^https?:\/\//i.test(station.url))
    .map(station => ({ genre: '', region: '', ...station }));
}

async function importRadioStations(input) {
  const file = input.files && input.files[0];
  if (!file) return;
  const text = await file.text();
  let incoming = [];
  try {
    const parsed = JSON.parse(text);
    incoming = normalizeRadioStations(Array.isArray(parsed) ? parsed : parsed.stations);
  } catch {
    incoming = parseRadioLines(text);
  }
  input.value = '';
  if (!incoming.length) {
    toast('文件里没有解析到有效的电台频道', 'bad');
    return;
  }
  const stations = radioStations();
  const known = new Set(stations.map(station => station.url));
  const added = incoming.filter(station => !known.has(station.url));
  stations.push(...added);
  renderPanel();
  const skipped = incoming.length - added.length;
  toast(`已导入 ${added.length} 个频道${skipped ? `，跳过 ${skipped} 个重复地址` : ''}`, 'ok');
}

function exportRadioStations() {
  const stations = getPath(state.values, 'radio.stations') || [];
  if (!stations.length) {
    toast('没有可导出的频道', 'bad');
    return;
  }
  const stamp = new Date().toISOString().slice(0, 19).replace(/[T:]/g, '-');
  const blob = new Blob([JSON.stringify(stations, null, 2)], { type: 'application/json' });
  const link = document.createElement('a');
  link.href = URL.createObjectURL(blob);
  link.download = `radio-stations-${stamp}.json`;
  link.click();
  URL.revokeObjectURL(link.href);
  toast(`已导出 ${stations.length} 个频道`, 'ok');
}

function readonlyHtml() {
  const shown = { device: getPath(state.values, 'device') };
  return `<div class="preview"><pre>${esc(JSON.stringify(shown, null, 2))}</pre></div>`;
}

function renderAlarms(view) {
  const header = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>`;
  const data = state.alarms;
  if (state.alarmError) {
    $('panel').innerHTML = `${header}<div class="card"><div class="empty">读取闹钟失败：${esc(state.alarmError)}</div>
      <button type="button" class="ghost" id="alarmReload">重试</button></div>`;
    $('alarmReload').addEventListener('click', () => loadAlarms(true));
    return;
  }
  if (!data) {
    $('panel').innerHTML = `${header}<div class="card"><div class="empty">正在读取闹钟…</div></div>`;
    return;
  }
  const alarms = data.alarms || [];
  const timers = data.timers || [];
  const rows = alarms.map(item => `
    <tr>
      <td>${esc(item.time)}<br><span class="muted">${esc(repeatLabel(item.repeat))}</span></td>
      <td>${esc(item.label || '（无备注）')}</td>
      <td>${esc(item.volume == null ? '' : `音量 ${item.volume}`)}</td>
      <td>${esc(item.status == null ? '' : `status ${item.status}`)}</td>
      <td><div class="row-actions">
        <button type="button" data-alarm-action="open" data-kind="alarm" data-id="${esc(item.id)}">启用</button>
        <button type="button" data-alarm-action="close" data-kind="alarm" data-id="${esc(item.id)}">停用</button>
        <button type="button" class="danger" data-alarm-action="delete" data-kind="alarm" data-id="${esc(item.id)}">删除</button>
      </div></td>
    </tr>`).join('');
  const timerRows = timers.map(item => `
    <tr>
      <td>${esc(item.ends_at)}<br><span class="muted">剩余 ${esc(remaining(item.remaining_s))}</span></td>
      <td>${esc(item.label || '倒计时')}</td>
      <td></td><td></td>
      <td><div class="row-actions">
        <button type="button" class="danger" data-alarm-action="delete" data-kind="timer" data-id="${esc(item.id)}">删除</button>
      </div></td>
    </tr>`).join('');

  $('panel').innerHTML = `${header}
    <div class="card"><h3>新建闹钟 <span class="hint">重复闹钟只需要时分；一次性闹钟可指定日期</span></h3>
      <div class="grid">
        <div class="field"><label>时间</label><input type="time" id="alarmTime" value="07:30"></div>
        <div class="field"><label>日期（一次性时可选）</label><input type="date" id="alarmDate"></div>
        <div class="field"><label>重复</label><select id="alarmRepeat">
          <option value="once">仅一次</option><option value="everyday">每天</option>
          <option value="workday">工作日</option><option value="mon_fri">周一到周五</option>
          <option value="weekend">周末</option><option value="holiday">节假日</option>
        </select></div>
        <div class="field"><label>备注</label><input type="text" id="alarmLabel" placeholder="起床"></div>
        <div class="field"><label>音量</label><input type="number" id="alarmVolume" min="0" max="100" value="50"></div>
      </div>
      <div style="margin-top:12px"><button type="button" class="primary" id="alarmCreate">创建闹钟</button></div>
    </div>
    <div class="card"><h3>设备闹钟（${alarms.length}）</h3>
      ${alarms.length ? `<table class="alarm-table"><thead><tr><th>时间</th><th>备注</th><th>音量</th><th>状态</th><th></th></tr></thead><tbody>${rows}</tbody></table>` : '<div class="empty">没有闹钟</div>'}
    </div>
    <div class="card"><h3>倒计时 <span class="hint">音箱上的 timer</span></h3>
      <div class="grid">
        <div class="field"><label>时长（秒）</label><input type="number" id="timerSeconds" min="1" max="86400" value="600"></div>
        <div class="field"><label>备注</label><input type="text" id="timerLabel" placeholder="倒计时"></div>
        <div class="field"><label>音量</label><input type="number" id="timerVolume" min="0" max="100" value="50"></div>
      </div>
      <div style="margin-top:12px"><button type="button" class="ghost" id="timerCreate">创建倒计时</button></div>
      ${timers.length ? `<table class="alarm-table" style="margin-top:12px"><thead><tr><th>结束时间</th><th>备注</th><th></th><th></th><th></th></tr></thead><tbody>${timerRows}</tbody></table>` : '<div class="empty">没有进行中的倒计时</div>'}
    </div>`;

  $('alarmCreate').addEventListener('click', createAlarm);
  $('timerCreate').addEventListener('click', createCountdown);
  $('panel').querySelectorAll('[data-alarm-action]').forEach(button => {
    button.addEventListener('click', () => alarmAction(button.dataset.alarmAction, button.dataset.kind, button.dataset.id));
  });
}

function repeatLabel(name) {
  return {
    once: '仅一次', everyday: '每天', workday: '工作日', mon_fri: '周一到周五',
    weekend: '周末', holiday: '节假日', weekly: '每周', monthly: '每月', yearly: '每年',
  }[name] || name || '';
}

function remaining(seconds) {
  if (!seconds) return '0 秒';
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return minutes ? `${minutes} 分 ${rest} 秒` : `${rest} 秒`;
}

async function createAlarm() {
  const time = $('alarmTime').value;
  const date = $('alarmDate').value;
  const repeat = $('alarmRepeat').value;
  if (!time) return toast('请选择时间', 'bad');
  const body = {
    time: date ? `${date} ${time}` : time,
    repeat,
    label: $('alarmLabel').value.trim(),
    volume: Number($('alarmVolume').value) || 50,
  };
  try {
    await api('/api/alarms', { method: 'POST', body: JSON.stringify(body) });
    toast('闹钟已创建', 'ok');
    loadAlarms();
  } catch (error) { toast(error.message, 'bad'); }
}

async function createCountdown() {
  const body = {
    seconds: Number($('timerSeconds').value) || 0,
    label: $('timerLabel').value.trim() || '倒计时',
    volume: Number($('timerVolume').value) || 50,
  };
  try {
    await api('/api/countdowns', { method: 'POST', body: JSON.stringify(body) });
    toast('倒计时已创建', 'ok');
    loadAlarms();
  } catch (error) { toast(error.message, 'bad'); }
}

async function alarmAction(action, kind, id) {
  if (action === 'delete' && !confirm(`确定删除这个${kind === 'alarm' ? '闹钟' : '倒计时'}？`)) return;
  try {
    await api('/api/alarms/action', { method: 'POST', body: JSON.stringify({ action, kind, id }) });
    toast('操作成功', 'ok');
    loadAlarms();
  } catch (error) { toast(error.message, 'bad'); }
}

async function loadAlarms(notify = false) {
  state.alarmError = '';
  try {
    state.alarms = await api('/api/alarms');
  } catch (error) {
    state.alarms = null;
    state.alarmError = error.message;
  }
  if (state.view === 'alarms') renderPanel();
  if (notify) {
    const count = state.alarms
      ? (state.alarms.alarms || []).length + (state.alarms.timers || []).length
      : 0;
    toast(state.alarmError ? `读取闹钟失败：${state.alarmError}` : `已刷新：${count} 个闹钟/倒计时`, state.alarmError ? 'bad' : 'ok');
  }
}

function renderDeploy(view) {
  const status = state.status || {};
  const meta = state.meta || {};
  const steps = (state.lastDeploy && state.lastDeploy.steps) || [];
  const pill = status.agent_running ? '<span class="pill ok">agent 运行中</span>'
    : status.reachable ? '<span class="pill bad">agent 未运行</span>'
      : '<span class="pill bad">设备不可达</span>';
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>设备状态</h3>
      <div class="grid">
        <div class="field"><label>状态</label><div>${pill}</div></div>
        <div class="field"><label>音箱地址</label><div>${esc(meta.speaker ? meta.speaker.host : '-')}</div></div>
        <div class="field"><label>设备配置路径</label><div>${esc(meta.speaker ? meta.speaker.config_path : '-')}</div></div>
        <div class="field"><label>NAS 副本</label><div>${esc(meta.path || '-')}</div></div>
        <div class="field"><label>历史备份</label><div>${esc(meta.backups == null ? '-' : `${meta.backups} 份`)}</div></div>
        <div class="field"><label>设备消息</label><div class="muted">${esc(status.message || '-')}</div></div>
      </div>
      <div style="margin-top:12px; display:flex; gap:8px; flex-wrap:wrap">
        <button type="button" class="primary" id="redeployBtn">重新推送并重启</button>
        <button type="button" class="ghost" id="importBtn">从音箱导入配置</button>
        <button type="button" class="ghost" id="reloadConfigBtn">丢弃本地修改并重新读取</button>
        <select id="cloneSource" style="display:none"></select>
        <button type="button" class="ghost" id="cloneBtn">从其他音箱克隆配置</button>
      </div>
    </div>
    <div class="card"><h3>最近一次部署结果</h3>
      ${steps.length ? `<ul class="steps">${steps.map(stepHtml).join('')}</ul>` : '<div class="empty">本次会话还没有部署记录</div>'}
      ${state.lastDeploy && state.lastDeploy.rolled_back ? '<p class="muted">部署失败，已自动回滚到上一版配置。</p>' : ''}
    </div>`;

  $('redeployBtn').addEventListener('click', redeploy);
  $('importBtn').addEventListener('click', importConfig);
  $('reloadConfigBtn').addEventListener('click', () => loadConfig(true, true));
  $('cloneBtn').addEventListener('click', cloneConfig);
  populateCloneSources();
}

// 克隆来源只能选“其他音箱”：当前音箱已经在 NAS 上了。
async function populateCloneSources() {
  const select = $('cloneSource');
  const button = $('cloneBtn');
  if (!select || !button) return;
  try {
    const data = await api('/api/speakers');
    const others = (data.items || []).filter(item => item.id !== data.active);
    if (!others.length) {
      button.disabled = true;
      button.title = '还没有其他音箱可克隆';
      return;
    }
    select.style.display = '';
    select.innerHTML = others
      .map(item => `<option value="${esc(item.id)}">${esc(item.name || item.host)}</option>`)
      .join('');
  } catch (error) {
    button.disabled = true;
    button.title = error.message;
  }
}

async function cloneConfig() {
  const select = $('cloneSource');
  const button = $('cloneBtn');
  const from = select && select.value;
  if (!from) { toast('请选择要克隆的音箱', 'bad'); return; }
  button.disabled = true;
  try {
    const result = await api('/api/config/clone', {
      method: 'POST',
      body: JSON.stringify({ from }),
    });
    toast(`已从 ${result.from} 克隆配置，点击部署即可应用`, 'good');
    await loadConfig(true, true);
  } catch (error) {
    toast(error.message, 'bad');
  } finally {
    button.disabled = false;
  }
}

async function renderConn(view) {
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>设备连接</h3><div class="empty">读取中…</div></div>`;
  try {
    await loadSpeakers();
  } catch (error) {
    toast(error.message, 'bad');
    return;
  }
  const items = (state.speakers && state.speakers.items) || [];
  const activeId = state.speakers ? state.speakers.active : '';
  if (state.connNew) {
    state.speakerSettings = blankSpeaker();
  } else {
    state.speakerSettings = items.find(item => item.id === activeId) || items[0] || {};
  }
  const settings = state.speakerSettings;
  const list = items.map(item => `
    <li>
      <div class="who">
        <strong>${esc(item.name || item.host)}${item.id === activeId ? '<span class="badge">当前</span>' : ''}</strong>
        <span>${esc(item.host)}:${esc(item.port)} · ${esc(item.user)}</span>
      </div>
      <div class="row-actions">
        ${item.id === activeId ? '' : `<button type="button" class="ghost" data-activate="${esc(item.id)}">切换</button>`}
        <button type="button" class="ghost danger" data-delete="${esc(item.id)}">删除</button>
      </div>
    </li>`).join('');
  const editing = state.connNew
    ? '添加音箱'
    : `编辑「${esc(settings.name || settings.host || '音箱')}」`;
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>已配置设备 <span class="hint">切换后配置、固件、闹钟、历史都作用于选中的音箱</span></h3>
      ${items.length ? `<ul class="device-list">${list}</ul>` : '<div class="empty">还没有添加音箱。</div>'}
      <div style="margin-top:12px"><button type="button" class="ghost" id="spAdd">添加音箱</button></div>
    </div>
    <div class="card"><h3>${editing} <span class="hint">口令以明文保存在 NAS 卷，仅供控制台使用</span></h3>
      <div class="grid">
        <div class="field"><label>设备名称</label><input type="text" id="spName" value="${esc(settings.name || '')}" autocomplete="off" spellcheck="false">
          <span class="sub">留空按顺序自动命名</span></div>
        <div class="field"><label>音箱地址</label><input type="text" id="spHost" value="${esc(settings.host || '')}" autocomplete="off" spellcheck="false"></div>
        <div class="field"><label>SSH 端口</label><input type="number" id="spPort" min="1" max="65535" value="${esc(settings.port || 22)}"></div>
        <div class="field"><label>用户名</label><input type="text" id="spUser" value="${esc(settings.user || '')}" autocomplete="off" spellcheck="false"></div>
        <div class="field"><label>SSH 口令</label><input type="password" id="spPwd" value="${esc(settings.password || '')}" autocomplete="new-password"></div>
        <div class="field"><label>额外 SSH 参数</label><input type="text" id="spExtra" value="${esc((settings.extra_args || []).join(' '))}" spellcheck="false">
          <span class="sub">空格分隔，通常留空</span></div>
        <div class="field"><label>设备配置路径</label><input type="text" id="spConfig" value="${esc(settings.config_path || '')}" spellcheck="false"></div>
        <div class="field"><label>启动脚本路径</label><input type="text" id="spLauncher" value="${esc(settings.launcher || '')}" spellcheck="false"></div>
        <div class="field"><label>固件镜像路径</label><input type="text" id="spImage" value="${esc(settings.image_path || '')}" spellcheck="false">
          <span class="sub">固件部署时写入这个路径</span></div>
        <div class="field"><label>agent 日志路径</label><input type="text" id="spLog" value="${esc(settings.log_path || '')}" spellcheck="false">
          <span class="sub">问答历史从这里同步</span></div>
      </div>
      <div style="margin-top:12px; display:flex; gap:8px; flex-wrap:wrap">
        <button type="button" class="primary" id="spSave">${state.connNew ? '添加并切换' : '保存连接'}</button>
        <button type="button" class="ghost" id="spTest">保存并测试</button>
        <button type="button" class="ghost" id="spReload">重新读取</button>
        ${state.connNew ? '' : '<button type="button" class="ghost danger" id="spDelete">删除这台</button>'}
      </div>
      <p class="muted" id="spResult"></p>
    </div>`;
  $('spAdd').addEventListener('click', () => {
    state.connNew = true;
    renderPanel();
  });
  $('spSave').addEventListener('click', () => saveSpeaker('spSave'));
  $('spTest').addEventListener('click', () => saveSpeaker('spTest'));
  $('spReload').addEventListener('click', () => {
    state.connNew = false;
    renderPanel();
    toast('已重新读取表单', 'ok');
  });
  const deleteButton = $('spDelete');
  if (deleteButton) deleteButton.addEventListener('click', () => deleteSpeaker(settings.id));
  document.querySelectorAll('[data-activate]').forEach(button => {
    button.addEventListener('click', () => activateSpeaker(button.dataset.activate));
  });
  document.querySelectorAll('[data-delete]').forEach(button => {
    button.addEventListener('click', () => deleteSpeaker(button.dataset.delete));
  });
}

function blankSpeaker() {
  return {
    name: '', host: '', port: 22, user: 'root', password: '', extra_args: [],
    config_path: '/data/open-xiaoai/agent.yaml',
    launcher: '/data/open-xiaoai/start-agent.sh',
    image_path: '/data/open-xiaoai/xiaoai-agent.gz',
    log_path: '/tmp/xiaoai-agent/xiaoai-agent.log',
  };
}

/// 顶栏设备下拉和「设备连接」页共用这份名单。
async function loadSpeakers() {
  const data = await api('/api/speakers');
  state.speakers = data;
  const select = $('speakerSelect');
  if (!select) return;
  if (!data.items || !data.items.length) {
    select.hidden = true;
    select.innerHTML = '';
    return;
  }
  select.hidden = false;
  select.innerHTML = data.items
    .map(item => `<option value="${esc(item.id)}">${esc(item.name || item.host)}</option>`)
    .join('');
  select.value = data.active || '';
}

/// 切换当前操作的音箱：所有接口都以「当前选中」为准。
async function activateSpeaker(id) {
  if (!id) return;
  try {
    await api(`/api/speakers/${encodeURIComponent(id)}/activate`, { method: 'POST' });
    state.connNew = false;
    await loadSpeakers();
    await loadConfig(false);
    await refreshStatus();
    renderPanel();
    toast('已切换音箱', 'ok');
  } catch (error) {
    toast(error.message, 'bad');
  }
}

async function deleteSpeaker(id) {
  if (!id) return;
  const item = ((state.speakers && state.speakers.items) || []).find(entry => entry.id === id);
  const label = item ? (item.name || item.host) : id;
  if (!confirm(`从控制台移除「${label}」？NAS 上的配置和历史文件会保留。`)) return;
  try {
    await api(`/api/speakers/${encodeURIComponent(id)}`, { method: 'DELETE' });
    state.connNew = false;
    await loadSpeakers();
    await loadConfig(false);
    await refreshStatus();
    renderPanel();
    toast('已移除', 'ok');
  } catch (error) {
    toast(error.message, 'bad');
  }
}

function connValues() {
  return {
    name: $('spName').value.trim(),
    host: $('spHost').value.trim(),
    port: Number($('spPort').value),
    user: $('spUser').value.trim(),
    password: $('spPwd').value,
    extra_args: $('spExtra').value.trim(),
    config_path: $('spConfig').value.trim(),
    launcher: $('spLauncher').value.trim(),
    image_path: $('spImage').value.trim(),
    log_path: $('spLog').value.trim(),
  };
}

async function saveSpeaker(buttonId) {
  const button = $(buttonId);
  const original = button.textContent;
  button.disabled = true;
  button.textContent = '保存中…';
  try {
    const creating = state.connNew;
    const result = creating
      ? await api('/api/speakers', {
        method: 'POST',
        body: JSON.stringify({ settings: connValues() }),
      })
      : await api(`/api/speakers/${encodeURIComponent(state.speakerSettings.id)}`, {
        method: 'PUT',
        body: JSON.stringify({ settings: connValues() }),
      });
    state.speakerSettings = result.settings;
    state.connNew = false;
    if (creating) {
      await api(`/api/speakers/${encodeURIComponent(result.settings.id)}/activate`, { method: 'POST' });
    }
    await loadSpeakers();
    await loadConfig(false);
    await refreshStatus();
    const tested = buttonId === 'spTest';
    const message = tested
      ? (state.status.reachable
        ? (state.status.agent_running ? '连接正常，agent 运行中' : '连接正常，agent 未运行')
        : `连接失败：${state.status.message || '无法连接'}`)
      : (creating ? '已添加并切换' : '连接参数已保存');
    toast(message, tested && !state.status.reachable ? 'bad' : 'ok');
    if (creating) {
      renderPanel();
    } else {
      const result = $('spResult');
      if (result) result.textContent = message;
      button.disabled = false;
      button.textContent = original;
    }
  } catch (error) {
    toast(error.message, 'bad');
    button.disabled = false;
    button.textContent = original;
  }
}

async function importConfig() {
  if (!confirm('用音箱上的 agent.yaml 覆盖 NAS 主副本？当前副本会先备份。')) return;
  const buttons = [$('importBtn'), $('bannerImport')].filter(Boolean);
  buttons.forEach(button => {
    button.disabled = true;
    button.textContent = '读取中…';
  });
  try {
    const result = await api('/api/config/import', { method: 'POST' });
    await loadConfig(false);
    await refreshStatus();
    renderPanel();
    toast(`已从音箱导入（现有 ${result.backups} 份备份）`, 'ok');
  } catch (error) {
    toast(error.message, 'bad');
  } finally {
    buttons.forEach(button => {
      button.disabled = false;
      button.textContent = '从音箱导入配置';
    });
  }
}

function fmtTime(epoch) {
  if (!epoch) return '—';
  try {
    return new Date(epoch * 1000).toLocaleString('zh-CN', { hour12: false });
  } catch {
    return '—';
  }
}

async function renderHistory(view) {
  const q = state.historyQuery || '';
  const from = state.historyFrom || '';
  const to = state.historyTo || '';
  const pageSize = state.historyPageSize || 20;
  const sizeOptions = [20, 50, 100]
    .map(size => `<option value="${size}"${size === pageSize ? ' selected' : ''}>${size} 条</option>`)
    .join('');
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>同步与查询</h3>
      <div class="grid">
        <div class="field"><label>开始时间</label><input type="datetime-local" id="hisFrom" value="${esc(from)}"></div>
        <div class="field"><label>结束时间</label><input type="datetime-local" id="hisTo" value="${esc(to)}"></div>
      </div>
      <div class="field" style="margin-top:12px"><label>关键词</label>
        <div class="inline-row">
          <input type="text" id="hisQuery" value="${esc(q)}" placeholder="搜索问题或回答" spellcheck="false">
          <button type="button" class="ghost" id="hisSearch">查询</button>
        </div>
      </div>
      <div style="margin-top:12px; display:flex; gap:8px; flex-wrap:wrap; align-items:center">
        <button type="button" class="primary" id="hisSync">从音箱同步</button>
        <button type="button" class="ghost" id="hisReload">刷新列表</button>
        <label class="muted">每页 <select id="hisPageSize" style="width:auto">${sizeOptions}</select></label>
      </div>
      <p class="muted" id="hisResult"></p>
      <p class="muted" id="hisSyncInfo">自动同步状态读取中…</p>
    </div>
    <div class="card"><h3>问答记录</h3>
      <div id="hisList"><div class="empty">读取中…</div></div>
      <div class="pager">
        <button type="button" class="ghost" id="hisPrev">上一页</button>
        <span class="muted" id="hisPageInfo">—</span>
        <button type="button" class="ghost" id="hisNext">下一页</button>
      </div>
    </div>`;
  const search = () => {
    state.historyQuery = $('hisQuery').value.trim();
    state.historyFrom = $('hisFrom').value;
    state.historyTo = $('hisTo').value;
    if (!historyRange().ok) return;
    state.historyPage = 1;
    loadHistory(true);
  };
  $('hisSearch').addEventListener('click', search);
  $('hisQuery').addEventListener('keydown', event => { if (event.key === 'Enter') search(); });
  $('hisFrom').addEventListener('change', search);
  $('hisTo').addEventListener('change', search);
  $('hisReload').addEventListener('click', () => loadHistory(true));
  $('hisSync').addEventListener('click', syncHistoryFromDevice);
  $('hisPageSize').addEventListener('change', event => {
    state.historyPageSize = Number(event.target.value) || 20;
    state.historyPage = 1;
    loadHistory();
  });
  $('hisPrev').addEventListener('click', () => {
    state.historyPage = Math.max(1, (state.historyPage || 1) - 1);
    loadHistory();
  });
  $('hisNext').addEventListener('click', () => {
    state.historyPage = (state.historyPage || 1) + 1;
    loadHistory();
  });
  await loadHistory();
}

/// 把页面上的本地时间转成秒级时间戳；结束时间按分钟粒度补到 59 秒。
function historyRange() {
  const fromText = state.historyFrom;
  const toText = state.historyTo;
  const fromMs = fromText ? new Date(fromText).getTime() : null;
  const toMs = toText ? new Date(toText).getTime() : null;
  if (fromText && Number.isNaN(fromMs)) {
    toast('开始时间格式不正确', 'bad');
    return { ok: false };
  }
  if (toText && Number.isNaN(toMs)) {
    toast('结束时间格式不正确', 'bad');
    return { ok: false };
  }
  if (fromMs !== null && toMs !== null && fromMs > toMs) {
    toast('开始时间不能晚于结束时间', 'bad');
    return { ok: false };
  }
  return {
    ok: true,
    from: fromMs === null ? null : Math.floor(fromMs / 1000),
    to: toMs === null ? null : Math.floor(toMs / 1000) + 59,
  };
}

async function loadHistory(notify = false) {
  const q = (state.historyQuery || '').trim();
  const range = historyRange();
  if (!range.ok) return;
  const pageSize = state.historyPageSize || 20;
  const params = new URLSearchParams({
    page: String(state.historyPage || 1),
    page_size: String(pageSize),
  });
  if (q) params.set('q', q);
  if (range.from !== null) params.set('from', String(range.from));
  if (range.to !== null) params.set('to', String(range.to));
  try {
    state.history = await api(`/api/history?${params}`);
    state.historyPage = state.history.page || 1;
  } catch (error) {
    state.history = { items: [], error: error.message };
  }
  if (state.view !== 'history') return;
  const list = $('hisList');
  const result = $('hisResult');
  if (!list) return;
  const syncNode = $('hisSyncInfo');
  if (syncNode) syncNode.textContent = syncInfoText(state.history);
  const items = state.history.items || [];
  const total = state.history.total ?? items.length;
  const pages = state.history.pages || 1;
  const page = state.historyPage || 1;
  if (result) {
    const filters = [];
    if (q) filters.push(`关键词“${q}”`);
    if (state.historyFrom || state.historyTo) filters.push('时间范围');
    result.textContent = state.history.error
      ? `读取失败：${state.history.error}`
      : `共 ${total} 条记录${filters.length ? `（已筛选：${filters.join('、')}）` : ''}`;
  }
  const pageInfo = $('hisPageInfo');
  if (pageInfo) pageInfo.textContent = `第 ${page} / ${pages} 页 · 共 ${total} 条`;
  const prev = $('hisPrev');
  const next = $('hisNext');
  if (prev) prev.disabled = page <= 1;
  if (next) next.disabled = page >= pages;
  const filtered = q || state.historyFrom || state.historyTo;
  list.innerHTML = items.length
    ? `<ul class="qa-list">${items.map(qaHtml).join('')}</ul>`
    : `<div class="empty">${filtered ? '没有匹配的问答' : '还没有同步到问答记录，点『从音箱同步』'}</div>`;
  if (notify) {
    toast(state.history.error ? `读取失败：${state.history.error}` : `已刷新：${total} 条记录`, state.history.error ? 'bad' : 'ok');
  }
}

function syncInfoText(data) {
  if (data && data.error) return `自动同步状态暂不可用：${data.error}`;
  const interval = data && data.interval_s ? data.interval_s : 60;
  const report = data && data.sync;
  const last = report
    ? `${fmtTime(report.epoch)}（${report.ok
      ? `新增 ${report.added} 条，共 ${report.total} 条`
      : `失败：${report.error || '未知错误'}`}）`
    : '尚未自动同步';
  const next = data && data.next_epoch ? fmtTime(data.next_epoch) : '即将开始';
  return `自动同步：每 ${interval} 秒一次 · 最近一次：${last} · 下次：${next}`;
}

function qaHtml(item) {
  const latency = item.total_ms ? `<span class="muted">${(item.total_ms / 1000).toFixed(1)} 秒</span>` : '';
  return `<li>
    <div class="qa-head"><span class="muted">${esc(fmtTime(item.epoch))}</span>${latency}</div>
    <div class="qa-row"><span class="qa-tag ask">问</span><div>${esc(item.user)}</div></div>
    <div class="qa-row"><span class="qa-tag answer">答</span><div>${esc(item.reply)}</div></div>
  </li>`;
}

async function syncHistoryFromDevice() {
  const button = $('hisSync');
  const original = button.textContent;
  button.disabled = true;
  button.textContent = '同步中…';
  try {
    const result = await api('/api/history/sync', { method: 'POST' });
    toast(`同步完成：新增 ${result.added} 条，共 ${result.total} 条`, 'ok');
    state.historyPage = 1;
    await loadHistory();
  } catch (error) {
    toast(error.message, 'bad');
    // 失败结果也由后端记录，刷新后能看到最近一次同步失败原因。
    await loadHistory().catch(() => {});
  } finally {
    button.disabled = false;
    button.textContent = original;
  }
}

async function renderSyslog(view) {
  const source = state.syslogSource || '/var/log/messages';
  const custom = state.syslogCustom || '';
  const q = state.syslogQuery || '';
  const lines = state.syslogLines || 500;
  const sizeOptions = [200, 500, 2000, 10000]
    .map(size => `<option value="${size}"${size === lines ? ' selected' : ''}>${size} 行</option>`)
    .join('');
  const options = syslogSourceOptions(source, custom);
  const pathList = syslogFixedSources()
    .concat(state.syslogSources && state.syslogSources.rotated || [])
    .map(item => `<option value="${esc(item.path)}"></option>`).join('');
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>查看与搜索</h3>
      <div class="grid">
        <div class="field"><label>日志文件</label><select id="sysSource">${options}</select></div>
        <div class="field"><label>自定义路径（可选）</label>
          <input type="text" id="sysCustom" value="${esc(custom)}" placeholder="/var/log/messages 或 /data/log/messages.0.gz" spellcheck="false" list="sysPaths">
          <datalist id="sysPaths">${pathList}</datalist>
        </div>
      </div>
      <div class="field" style="margin-top:12px"><label>关键词（字面量匹配，留空显示全部）</label>
        <div class="inline-row">
          <input type="text" id="sysQuery" value="${esc(q)}" placeholder="例如 mipns、error、kernel" spellcheck="false">
        </div>
      </div>
      <div style="margin-top:12px; display:flex; gap:8px; flex-wrap:wrap; align-items:center">
        <button type="button" class="primary" id="sysLoad">读取 / 搜索</button>
        <button type="button" class="ghost" id="sysDownload">导出当前内容</button>
        <label class="muted">显示尾部 <select id="sysLines" style="width:auto">${sizeOptions}</select></label>
        <span class="muted" id="sysInfo"></span>
      </div>
    </div>
    <div class="card"><h3>日志内容</h3>
      <pre id="sysPre" class="syslog" style="max-height:60vh; overflow:auto; font-size:12px; line-height:1.5"><div class="empty">选择日志文件后点『读取 / 搜索』。</div></pre>
    </div>`;
  $('sysSource').addEventListener('change', event => {
    state.syslogSource = event.target.value;
    if (event.target.value !== '__custom__') {
      state.syslogCustom = '';
      $('sysCustom').value = '';
    }
  });
  $('sysCustom').addEventListener('input', event => {
    state.syslogCustom = event.target.value.trim();
  });
  $('sysCustom').addEventListener('change', event => {
    state.syslogCustom = event.target.value.trim();
    if (state.syslogCustom) state.syslogSource = '__custom__';
  });
  $('sysQuery').addEventListener('input', event => {
    state.syslogQuery = event.target.value;
  });
  $('sysQuery').addEventListener('keydown', event => { if (event.key === 'Enter') loadSyslog(true); });
  $('sysLoad').addEventListener('click', () => loadSyslog(true));
  $('sysLines').addEventListener('change', event => {
    state.syslogLines = Number(event.target.value) || 500;
    loadSyslog();
  });
  $('sysDownload').addEventListener('click', downloadSyslog);
  await loadSyslog();
}

/// 下拉框选项：固定日志源 + 轮转归档（首次进入时异步补进 datalist 与分组）。
function syslogSourceOptions(source, custom) {
  const fixed = syslogFixedSources().map(item =>
    `<option value="${esc(item.path)}"${!custom && item.path === source ? ' selected' : ''}>${esc(item.label)} · ${esc(item.path)}</option>`
  ).join('');
  const items = (state.syslogSources && state.syslogSources.rotated) || [];
  const optionFor = item => {
    const kb = (item.size / 1024).toFixed(0);
    return `<option value="${esc(item.path)}"${!custom && item.path === source ? ' selected' : ''}>归档 ${esc(item.name)} · ${kb} KB · ${esc(item.mtime)}</option>`;
  };
  const groupBy = kind => items
    .filter(item => (item.kind || 'firmware') === kind)
    .map(optionFor)
    .join('');
  const firmware = groupBy('firmware');
  const weekly = groupBy('weekly');
  const customSelected = custom || source === '__custom__' ? ' selected' : '';
  const chosen = custom && !customSelected ? `<option value="${esc(custom)}" selected>${esc(custom)}</option>` : '';
  return `${fixed}${chosen}
    <option value="__custom__"${customSelected}>自定义路径…</option>
    ${firmware ? `<optgroup label="固件 /data/log 归档">${firmware}</optgroup>` : ''}
    ${weekly ? `<optgroup label="一周轮转归档">${weekly}</optgroup>` : ''}`;
}

function syslogFixedSources() {
  return state.syslogSources && state.syslogSources.sources
    ? state.syslogSources.sources
    : [{ path: '/var/log/messages', label: '固件 syslog（实时，重启后清空）' }];
}

function syslogChosenPath() {
  if (state.syslogSource === '__custom__') return state.syslogCustom;
  return state.syslogCustom || state.syslogSource;
}

async function loadSyslog(notify = false) {
  const pre = $('sysPre');
  const info = $('sysInfo');
  const path = syslogChosenPath();
  if (!path) {
    if (pre) pre.innerHTML = '<div class="empty">请选择或填写日志文件路径。</div>';
    return;
  }
  if (pre) pre.innerHTML = '<div class="empty">读取中…</div>';
  if (state.syslogSources === null) {
    state.syslogSources = await api('/api/syslog/sources').catch(() => ({ sources: [], rotated: [] }));
    // 归档列表到手后重建下拉框，保持当前选择不变。
    if (state.view === 'syslog' && $('sysSource')) {
      $('sysSource').innerHTML = syslogSourceOptions(state.syslogSource, state.syslogCustom);
    }
  }
  const params = new URLSearchParams({ path, lines: String(state.syslogLines || 500) });
  const q = (state.syslogQuery || '').trim();
  if (q) params.set('q', q);
  let data;
  try {
    data = await api(`/api/syslog?${params}`);
    state.syslogText = data.text || '';
    state.syslogError = '';
  } catch (error) {
    state.syslogText = '';
    state.syslogError = error.message;
  }
  if (state.view !== 'syslog' || !$('sysPre')) return;
  const node = $('sysPre');
  if (state.syslogError) {
    node.innerHTML = `<div class="empty">读取失败：${esc(state.syslogError)}</div>`;
    if (info) info.textContent = '';
    if (notify) toast(`读取失败：${state.syslogError}`, 'bad');
    return;
  }
  const kb = (state.syslogText.length / 1024).toFixed(1);
  node.innerHTML = state.syslogText.trim()
    ? syslogHighlight(state.syslogText, q)
    : '<div class="empty">没有内容（文件为空或没有匹配行）。</div>';
  node.scrollTop = node.scrollHeight;
  const truncated = state.syslogText.length >= 2 * 1024 * 1024 - 512;
  if (info) info.textContent = `${path} · ${data.lines} 行 / ${kb} KB${truncated ? '（已截断，仅保留末尾 2MB）' : ''}`;
  if (notify) toast(`已读取 ${data.lines} 行`, 'ok');
}

/// 按行转义后高亮关键词（大小写不敏感的字面量匹配）。
function syslogHighlight(text, query) {
  const render = typeof query === 'string' && query
    ? line => {
        const lower = line.toLowerCase();
        const needle = query.toLowerCase();
        let out = '';
        let index = 0;
        for (;;) {
          const at = lower.indexOf(needle, index);
          if (at < 0) return out + esc(line.slice(index));
          out += esc(line.slice(index, at)) + `<mark>${esc(line.slice(at, at + needle.length))}</mark>`;
          index = at + needle.length;
        }
      }
    : esc;
  return text.split('\n').map(render).join('\n');
}

function downloadSyslog() {
  if (!state.syslogText) {
    toast('当前没有可导出的内容', 'bad');
    return;
  }
  const path = syslogChosenPath() || 'syslog';
  const base = path.split('/').pop().replace(/\.gz$/, '') || 'syslog';
  const stamp = new Date().toISOString().slice(0, 19).replace(/[T:]/g, '-');
  const blob = new Blob([state.syslogText], { type: 'text/plain;charset=utf-8' });
  const link = document.createElement('a');
  link.href = URL.createObjectURL(blob);
  link.download = `${base}-${stamp}.log`;
  link.click();
  URL.revokeObjectURL(link.href);
  toast(`已导出 ${state.syslogText.split('\n').length} 行`, 'ok');
}

async function renderFirmware(view) {
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>当前固件</h3><div class="empty">读取中…</div></div>`;
  let info = {};
  try {
    info = await api('/api/firmware');
  } catch (error) {
    toast(error.message, 'bad');
  }
  const current = info.current;
  const previous = info.previous;
  const mb = size => `${(size / 1_048_576).toFixed(1)} MB`;
  $('panel').innerHTML = `<h2>${esc(view.title)}</h2><p class="section-note">${esc(view.note)}</p>
    <div class="card"><h3>当前固件（NAS 暂存）</h3>
      <div class="grid">
        <div class="field"><label>版本</label><div>${esc(current && current.version ? current.version : '-')}</div></div>
        <div class="field"><label>文件名</label><div>${esc(current ? current.name : '-')}</div></div>
        <div class="field"><label>大小</label><div>${current ? mb(current.size) : '-'}</div></div>
        <div class="field"><label>上传时间</label><div>${esc(current ? current.at : '-')}</div></div>
        <div class="field"><label>设备镜像路径</label><div>${esc(info.image_path || '-')}</div></div>
        <div class="field"><label>音箱地址</label><div>${esc(info.host || '未配置（先去『设备连接』填写）')}</div></div>
        <div class="field"><label>上一版（回滚用）</label><div>${esc(previous ? `${previous.version ? `${previous.version} · ` : ''}${previous.name} · ${mb(previous.size)}` : '无')}</div></div>
      </div>
    </div>
    <div class="card"><h3>上传并部署</h3>
      <div class="field"><label>固件文件</label>
        <input type="file" id="fwFile" accept=".gz,application/gzip">
        <span class="sub">只支持 xiaoai-agent.gz（gzip，最大 32 MB）</span></div>
      <div style="margin-top:12px">
        <button type="button" class="primary" id="fwUpload">上传并部署</button>
      </div>
      <ul class="steps" id="fwSteps"></ul>
      <p class="muted" id="fwResult"></p>
    </div>`;
  $('fwUpload').addEventListener('click', uploadFirmware);
}

async function uploadFirmware() {
  const file = $('fwFile').files && $('fwFile').files[0];
  if (!file) { toast('先选择一个 xiaoai-agent.gz 文件', 'bad'); return; }
  if (!/\.gz$/i.test(file.name)) { toast('需要 gzip 格式（.gz）', 'bad'); return; }
  if (!confirm(`上传并部署 ${file.name}？agent 会重启，失败会自动回滚。`)) return;
  const button = $('fwUpload');
  const original = button.textContent;
  button.disabled = true;
  button.textContent = '部署中…';
  const steps = $('fwSteps');
  const result = $('fwResult');
  steps.innerHTML = '';
  if (result) result.textContent = '';
  try {
    const form = new FormData();
    form.append('file', file);
    const response = await fetch('/api/firmware', { method: 'POST', body: form });
    const text = await response.text();
    let data;
    try { data = text ? JSON.parse(text) : {}; } catch { data = { error: text }; }
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`);
    steps.innerHTML = (data.steps || []).map(stepHtml).join('');
    if (data.ok) {
      if (result) result.textContent = '固件已推送并生效。';
      toast('固件部署成功', 'ok');
    } else {
      if (result) result.textContent = data.rolled_back ? '部署失败，已回滚上一版。' : '部署失败。';
      toast(data.rolled_back ? '固件部署失败，已回滚' : '固件部署失败', 'bad');
    }
    await refreshStatus();
  } catch (error) {
    if (result) result.textContent = error.message;
    toast(error.message, 'bad');
  } finally {
    button.disabled = false;
    button.textContent = original;
  }
}

function stepHtml(step) {
  return `<li><span class="mark ${step.ok ? 'ok' : 'bad'}">${step.ok ? '成功' : '失败'}</span>
    <div><div>${esc(step.name)}</div>${step.detail ? `<div class="detail">${esc(step.detail)}</div>` : ''}</div></li>`;
}

async function redeploy() {
  const button = $('redeployBtn');
  button.disabled = true;
  button.textContent = '推送中…';
  try {
    const result = await api('/api/deploy', { method: 'POST' });
    state.lastDeploy = result;
    showDeployResult(result);
    toast(result.ok ? '配置已推送并重启' : (result.rolled_back ? '部署失败，已回滚' : '部署失败'), result.ok ? 'ok' : 'bad');
    await refreshStatus();
    renderPanel();
  } catch (error) {
    toast(error.message, 'bad');
  } finally {
    button.disabled = false;
    button.textContent = '重新推送并重启';
  }
}

function showDeployResult(result) {
  $('modalSteps').innerHTML = (result.steps || []).map(stepHtml).join('');
  $('modalNote').textContent = result.ok
    ? '配置已生效。'
    : result.rolled_back ? '部署失败，已自动回滚。' : '部署失败。';
  $('modal').hidden = false;
}

async function saveAndDeploy() {
  const button = $('deployBtn');
  button.disabled = true;
  button.textContent = '部署中…';
  try {
    const result = await api('/api/config', { method: 'PUT', body: JSON.stringify({ values: state.values }) });
    state.lastDeploy = result;
    showDeployResult(result);
    if (result.ok) toast('配置已保存并生效', 'ok');
    else toast(result.rolled_back ? '部署失败，已回滚' : '部署失败', 'bad');
    await loadConfig(false);
    await refreshStatus();
  } catch (error) {
    toast(error.message, 'bad');
  } finally {
    button.disabled = false;
    button.textContent = '保存并部署';
  }
}

async function refreshStatus() {
  try {
    state.status = await api('/api/status');
  } catch (error) {
    state.status = { reachable: false, agent_running: false, message: error.message };
  }
  const pill = $('devicePill');
  if (!state.meta || !getPath(state.meta, 'speaker.host')) {
    pill.textContent = '未配置设备';
    pill.className = 'pill bad';
  } else if (state.status.agent_running) {
    pill.textContent = '在线';
    pill.className = 'pill ok';
  } else {
    pill.textContent = state.status.reachable ? 'agent 未运行' : '不可达';
    pill.className = 'pill bad';
  }
}

async function loadConfig(rerender = true, notify = false) {
  try {
    const data = await api('/api/config');
    state.values = data.values && typeof data.values === 'object' ? data.values : {};
    state.meta = data;
    $('hostLabel').textContent = `${data.speaker.name || data.speaker.host || '未配置设备'} · 配置 ${data.path}`;
    $('footPath').textContent = data.path || '';
    renderBanner();
    if (rerender) renderPanel();
    if (notify) toast('已重新读取配置', 'ok');
  } catch (error) {
    toast(`读取配置失败：${error.message}`, 'bad');
  }
}

/// 首次运行（NAS 副本还是模板）时提示导入音箱配置。
function renderBanner() {
  const banner = $('banner');
  const meta = state.meta || {};
  if (meta.source === 'template') {
    const hasHost = Boolean(getPath(meta, 'speaker.host'));
    banner.hidden = false;
    banner.innerHTML = `<div class="banner-text">
        <strong>首次运行：还没有导入音箱上的配置</strong>
        <span class="muted">当前表单是默认模板。${hasHost ? '点击右侧按钮从音箱读取现有配置。' : '先在『设备连接』里填写音箱地址，再回来导入。'}</span>
      </div>
      <div style="display:flex; gap:8px; flex-wrap:wrap">
        ${hasHost ? '<button type="button" class="primary" id="bannerImport">导入音箱配置</button>' : ''}
        <button type="button" class="ghost" id="bannerConn">设备连接</button>
      </div>`;
    const importButton = $('bannerImport');
    if (importButton) importButton.addEventListener('click', importConfig);
    $('bannerConn').addEventListener('click', () => switchView('conn'));
  } else if (meta.source === 'speaker') {
    banner.hidden = false;
    banner.innerHTML = `<div class="banner-text">
        <strong>已从音箱导入配置</strong>
        <span class="muted">核对后点右上角『保存并部署』才会下发到设备。</span>
      </div>
      <button type="button" class="ghost" id="bannerDismiss">知道了</button>`;
    $('bannerDismiss').addEventListener('click', () => { banner.hidden = true; });
  } else {
    banner.hidden = true;
    banner.innerHTML = '';
  }
}

async function boot() {
  renderNav();
  bindGlobal();
  try {
    await loadSpeakers();
  } catch (error) {
    toast(`读取设备列表失败：${error.message}`, 'bad');
  }
  await Promise.all([loadConfig(), refreshStatus()]);
  renderPanel();
}

function bindGlobal() {
  $('refreshBtn').addEventListener('click', async () => {
    await loadSpeakers().catch(() => {});
    await loadConfig();
    await refreshStatus();
    if (state.view === 'alarms') loadAlarms();
    if (state.view === 'history') loadHistory();
    if (state.view === 'firmware' || state.view === 'deploy') renderPanel();
    toast('已刷新', 'ok');
  });
  $('speakerSelect').addEventListener('change', event => activateSpeaker(event.target.value));
  $('deployBtn').addEventListener('click', saveAndDeploy);
  $('modalClose').addEventListener('click', () => { $('modal').hidden = true; });
  $('modal').addEventListener('click', event => {
    if (event.target === $('modal')) $('modal').hidden = true;
  });
}

boot();
