[English](configuration.md) · [返回快速开始](../README.zh-CN.md#快速开始)

# 配置与排障

本页供查阅运行时设置、可选的文档服务凭据和规划能力排障。安装步骤以及 CLI、桌面端共用的工作流见 [README](../README.zh-CN.md#首次工作流)。

- [Codex 原生配置](#native-codex-configuration)
- [Codex 软件包选择](#codex-package-selection)
- [全局 AGENTS 指引](#global-agents-instructions)
- [模型选择](#model-choice)
- [Context7 认证](#context7-authentication)
- [回退运行时设置](#reverting-runtime-settings)

<a id="native-codex-configuration"></a>

## Codex 原生配置

Home Manager 已提供这些运行时默认值。其他安装方式需将以下片段合并到执行主机的持久 Codex 配置中一次（`CODEX_HOME/config.toml`，默认 `~/.codex/config.toml`）：

```toml
plan_mode_reasoning_effort = "high"

[features]
context_management.experimental_mode = true
code_mode.enabled = true
code_mode_mcp_result_dedup = true
default_mode_request_user_input = true
```

| 配置项 | 用途与依赖 |
|---|---|
| `plan_mode_reasoning_effort` | 提高 Plan Mode 的推理强度，不改变模型。 |
| `context_management.experimental_mode` | 请求启用实验性原生上下文管理；它不能覆盖服务端 rollout，也不能覆盖服务端为当前账户和模型下发的能力状态。认证方式、启动模型、客户端及当前会话也必须符合资格。请按共用的[任务启动说明](../README.zh-CN.md#首次工作流)操作。 |
| `code_mode.enabled` | 请求启用 Code Mode，需要匹配的 Code Mode companion host。Home Manager 默认包包含它，替代包或独立 CLI 则不一定具备；缺少 host 时应设为 `false`。 |
| `code_mode_mcp_result_dedup` | Codex 0.177.3 启用 Code Mode 时，若成功的 MCP 结果只有一个纯文本内容块，其中的 JSON 与非空结构化结果相等，显示时会省略重复内容。脚本仍可读取两个字段。 |
| `default_mode_request_user_input` | 让 Default Mode 可以使用结构化提问，不会自动调用 Grilling 或其他提问工作流。 |

将片段合并到现有文件，保留无关配置。`plan_mode_reasoning_effort` 放在顶层，功能开关放在 `[features]`。就地修改已有键。若 `context_management` 或 `code_mode` 目前为布尔值，请用上面的点分形式替换，避免重复定义 TOML 键。

保存后[重新加载执行运行时](../README.zh-CN.md#更新后重新加载)。配置开关只是请求能力，不能证明当前任务已经具备它们，也不保证结果更好。实验需要受支持的 OpenAI 后端及符合资格的 ChatGPT 会话，服务端仍可不向启动模型开放该能力。当前开放范围请查阅[模型文档](https://learn.chatgpt.com/docs/models#experimental-context-management)。正式规划和审查的前提见[工作流指南](workflow.zh-CN.md#overview)。

官方[配置参考](https://learn.chatgpt.com/docs/config-file/config-reference)说明了上下文管理、Code Mode 和 Plan Mode 推理强度。Default Mode 提问开关则由已核对的 Codex [功能声明](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/features/src/lib.rs)及[结构化提问测试](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/core/tests/suite/request_user_input.rs)支持。

托管默认值不设置 `token_budget`、`subagent_default_context_limits`、
`defer_mailbox_preemption` 和 `login_shell_package_path`。检查使用固定 0.177.3 的
[Draft 07 配置 schema](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/core/config.schema.json)，
校验实际生成和合并的 TOML、文档片段及原生角色文件。通过 schema 校验不能证明实际工具可用。

诊断正式规划能力时，先从可信会话元数据读取当前模型和模式，再检查实际工具：

- 原生 `new_context` 可用时直接暴露；不为测试切窗而调用它。
- `get_context_remaining` 可用时可调用。认定缺失前须解析嵌套工具目录，不能仅凭其中没有直接条目下结论。
- 当前模式须提供可用的结构化提问工具。

核实当前模式下实际可调用的工具，包括嵌套目录。[Improve 技能](../src/improve/SKILL.md#formal-planning-prerequisites)规定了正式规划前提和上下文工具不可用时的临时流程。在正常工作中观察运行结果，未观察项标记 `NOT RUN`。

<a id="codex-package-selection"></a>

## Codex 软件包选择

Home Manager 选项 `programs.codexBase.package` 默认使用本仓库打包的独立 Codex CLI。将它设为另一个 Nix 包后，Home Manager 会安装该包，`codex-improve` 和 `codex-doctor` 也会使用该包的 `bin/codex`：

```nix
programs.codexBase.package = inputs.some-cli.packages.${pkgs.system}.default;
```

所选包必须提供可执行的 `bin/codex`，并自行提供所需的沙箱和 Code Mode 配套资源。此选项不会替换桌面应用内嵌的后台，也不会改变其他项目的 devShell。社区包的实际兼容性需在消费方环境中验证；仅设置该选项不能证明运行兼容。

<a id="global-agents-instructions"></a>

## 全局 AGENTS 指引

`programs.codexBase.extraInstructions` 是 Nix 的 `lines` 选项（字符串），默认值为空。Home Manager 先写入仓库提供的基础指引；仅当附加内容非空时，才以一个空行分隔并追加到用户的全局 `.codex/AGENTS.md`。Codex 在每个项目中都会读取这份指引。代理等环境专属策略应写在消费方的 Home Manager 模块中，例如：

```nix
{ ... }: {
  programs.codexBase.extraInstructions = ''
    If this host's proxy blocks a fetch, report the failing URL and status.
  '';
}
```

此选项的多个定义通过 Nix 原生模块机制合并；需要控制它们的相对顺序时，可使用 `lib.mkBefore` 或 `lib.mkAfter`。可移植插件不安装全局指引。

<a id="model-choice"></a>

## 模型选择

Home Manager 默认使用 `gpt-6.2-sol`，推理强度和 verbosity 均为 medium；普通 Plan Mode
使用同一模型和 high 推理强度。正式规划及独立计划审阅使用 `gpt-6.3-astra` / xhigh。
插件不会修改主会话的模型。规划前提和角色表见[工作流指南](workflow.zh-CN.md#execution)，
公开模板证据及其边界见[客户端来源](architecture.md#pinned-client-evidence)。

## 模型上下文默认值

Codex Base 不设置 `model_context_window` 和 `model_auto_compact_token_limit`，并保留用户覆盖值。Codex 模型目录按刷新策略使用远程、缓存或内置元数据。它优先使用 `context_window`，缺省时使用 `max_context_window`；用户窗口覆盖值不能超过模型上限。

Improve 创建实施根和审查根时会启用 `features.subagent_default_context_limits`。
这些会话的子代理采用各自所选模型的默认上下文窗口和自动压缩阈值。显式设置的限制
仍适用于父会话。普通会话及其子代理继续遵循用户配置。

可用预算使用模型配置的百分比，默认 95%；自动压缩阈值取指定阈值与窗口 90% 的较小者。对于 500,000 token 的窗口，仅在使用 95% 且没有更低指定阈值时，可用预算为 475,000、压缩阈值为 450,000。这不是对账户或模型的承诺。窗口大小不能证明原生上下文工具实际可调用。

显示窗口与预期不符时，依次检查：实际执行的二进制及版本（包括桌面或 SSH
App Server）、所选模型、在线或缓存/内置目录、有效配置及启动覆盖，最后在
重新加载运行时后创建新对话。不要自动删除用户覆盖值。
[模型管理器源码](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/models-manager/src/manager.rs)
、[模型元数据](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/models-manager/src/model_info.rs)
和[协议公式](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/protocol/src/openai_models.rs)
解释了目录解析和预算；另见官方[配置参考](https://learn.chatgpt.com/docs/config-file/config-reference)。

更新消费方的 `codex-base` 输入会更新模块与技能。若消费方覆盖了
`programs.codexBase.package`，可执行文件则跟随另选的软件包及其锁文件。
应分别检查两条继承路径，不能假定更新技能也升级了 Codex。

<a id="context7-authentication"></a>

## Context7 认证

Context7 通过 MCP（Codex 连接外部工具的协议）提供公开文档。两种安装方式共用相同的路由技能：先查 Context7，匿名结果不足时再用认证 Context7 fallback，最后回退到官方一手资料。原生配置可以覆盖插件的同名端点。查询只能包含聚焦的公开检索词，不能包含密钥或私有内容。

匿名 Context7 无需账户。认证属于可选的用户级配置，Codex Base 不会内置共享密钥。

### 仅安装插件

如需保留匿名优先顺序，另加一个 OAuth fallback：

```console
codex mcp add context7_auth --url https://mcp.context7.com/mcp/oauth
codex mcp login context7_auth
```

这不会改变插件的 `context7` 端点。Context7 官方的 [`npx ctx7 setup --codex`](https://context7.com/docs/clients/codex) 会用同名 `context7` 创建原生认证配置，且可能补充智能体指引。这会覆盖插件默认值；只有希望将认证 Context7 作为主连接而非 fallback 时，才应使用该命令。

### Nix / Home Manager

让模块指向运行时密钥文件：

```nix
programs.codexBase.context7ApiKeyFile = /run/secrets/context7-api-key;
```

明文密钥不能写入 Nix 源码或 Nix store，应由 SOPS、agenix 等密钥管理器提供该文件。Home Manager 会保留匿名 `context7` 并添加 `context7_auth`；后者的包装器会读取文件，把 `CONTEXT7_API_KEY` 传给本地 MCP 服务。

### 验证认证

完成任一配置后，[重新加载运行时](../README.zh-CN.md#更新后重新加载)，再运行 `codex mcp list --json`。服务已注册不能证明凭据可用；一次性诊断时，可以要求 Codex 用 `context7_auth` 查询一项聚焦的公开文档。Nix stdio 适配器显示 `auth_status: "unsupported"` 属于正常现象，因为它的 API key 认证不由 Codex 管理。

匿名 Context7 弹出的认证提示会暂停当前工具调用，不代表认证 fallback 已经执行。先处理或关闭提示，让调用返回后路由才能继续。

<a id="reverting-runtime-settings"></a>

## 回退运行时设置

保留无关配置，将 `plan_mode_reasoning_effort` 恢复为先前的值。要禁用这些功能，应明确将 `context_management.experimental_mode`、`code_mode.enabled` 和 `default_mode_request_user_input` 设为 `false`。从覆盖层删除键或回退源码，不会清除已经写入 `config.toml` 的值。

Home Manager 用户还应在激活前撤销托管覆盖层中的对应设置，否则激活时会再次写入托管值。有效配置改变后，按[重新加载说明](../README.zh-CN.md#更新后重新加载)操作。

回退到支持 `code_mode_mcp_result_dedup` 的版本时，恢复原值，原先没有该键则删除。回退到 Codex 0.170.0 时，先撤销托管注入并恢复之前的软件包和配置，再从实际使用的 `CODEX_HOME/config.toml` 及 Home Manager 的 `$HOME/.codex/config.toml` 删除该键，路径不同时分别处理，保留无关设置。即使设为 `false`，严格配置也会拒绝该键。重读文件后，验证 `codex --strict-config app-server` 成功应答 `initialize`，关闭输入后以 0 退出。

## 保留用户配置

Home Manager 合并受管配置值，同时保留无关的用户配置表、自定义 MCP 和上下文窗口覆盖值。更新不会自动删除用户自定义条目。

Home Manager 不再提供 `personality`。Codex 0.177.3 仍接受 `friendly` 和 `pragmatic`，
但它们不再选择文风。合并器保留已有用户值；移除托管默认值不代表真实 Home 已清理，也不新增迁移步骤。
