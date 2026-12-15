[简体中文](configuration.zh-CN.md) · [Back to Quick start](../README.md#quick-start)

# Configuration and troubleshooting

Use this page for runtime settings, optional documentation-service credentials, and planning-capability troubleshooting. Installation and the shared CLI/desktop workflow are in the [README](../README.md#first-workflow).

- [Native Codex configuration](#native-codex-configuration)
- [Codex package selection](#codex-package-selection)
- [Global AGENTS instructions](#global-agents-instructions)
- [Model choice](#model-choice)
- [Context7 authentication](#context7-authentication)
- [Reverting runtime settings](#reverting-runtime-settings)

## Native Codex configuration

Home Manager already supplies these runtime defaults. For other installations, merge this fragment once into the execution host's persistent Codex config (`CODEX_HOME/config.toml`, default `~/.codex/config.toml`):

```toml
plan_mode_reasoning_effort = "high"

[features]
context_management.experimental_mode = true
code_mode.enabled = true
code_mode_mcp_result_dedup = true
default_mode_request_user_input = true
```

| Setting | Purpose and dependency |
|---|---|
| `plan_mode_reasoning_effort` | Gives Plan Mode more reasoning effort; it does not change the model. |
| `context_management.experimental_mode` | Requests experimental native context management. It cannot override service rollout or the server-provided capability for the signed-in account and model. Authentication, starting model, client, and live session must also be eligible. Follow the shared [task-start instructions](../README.md#first-workflow). |
| `code_mode.enabled` | Requests Code Mode, which requires the matching Code Mode companion host. The default Home Manager package includes it; a replacement package or standalone CLI may not. Set this to `false` if the host is unavailable. |
| `code_mode_mcp_result_dedup` | In Codex 0.177.3 with Code Mode enabled, omits duplicate content from the display of a successful MCP result when its sole content block is plain text containing JSON equal to the non-null structured result. The script can still read both fields. |
| `default_mode_request_user_input` | Makes structured questions available in Default Mode. It does not automatically invoke Grilling or another question workflow. |

Merge this fragment into your existing file and keep unrelated settings. Put `plan_mode_reasoning_effort` at the top level and the feature toggles in `[features]`. Update existing keys in place. Replace boolean `context_management` or `code_mode` entries with the dotted form above to avoid duplicate TOML keys.

After saving, [reload the execution runtime](../README.md#reload-after-an-update). Configured flags request features; they do not prove that the live task provides them or guarantee better results. The experiment requires an eligible ChatGPT session on the supported OpenAI backend, and the service can still withhold the capability from the starting model. Consult the current [model documentation](https://learn.chatgpt.com/docs/models#experimental-context-management) for availability. See the [workflow guide](workflow.md#overview) for formal planning and review prerequisites.

The official [configuration reference](https://learn.chatgpt.com/docs/config-file/config-reference) covers context management, Code Mode, and Plan Mode effort. The Default Mode question flag is supported by the verified Codex [feature declaration](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/features/src/lib.rs) and [request-user-input tests](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/core/tests/suite/request_user_input.rs).

Managed defaults leave `token_budget`, `subagent_default_context_limits`,
`defer_mailbox_preemption`, and `login_shell_package_path` unset. The checks use
the pinned 0.177.3 [Draft 07 configuration schema](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/core/config.schema.json)
to validate the actual generated and merged TOML, documentation fragments, and
native role files. Schema validity does not prove live tool availability.

For formal planning diagnostics, read the current model and mode from trusted session metadata, then inspect the actual tools:

- Native `new_context` is exposed directly when available; do not invoke it just to test a context switch.
- `get_context_remaining` is callable when available. Resolve nested tool catalogs before concluding it is missing; lack of a direct entry there is insufficient.
- A structured question tool must be available in the current mode.

Verify actual tool availability in the current mode, including nested tool catalogs. The [Improve skill](../src/improve/SKILL.md#formal-planning-prerequisites) defines the formal planning prerequisites and the temporary context-tool procedure. Observe otherwise required work and mark unobserved behavior `NOT RUN`.

<a id="codex-package-selection"></a>

## Codex package selection

The Home Manager option `programs.codexBase.package` defaults to this repository's standalone Codex CLI package. Set it to another Nix package to install that package and make `codex-improve` and `codex-doctor` use its `bin/codex`:

```nix
programs.codexBase.package = inputs.some-cli.packages.${pkgs.system}.default;
```

The supplied package must provide an executable `bin/codex` and any sandbox or Code Mode companion resources it needs. The option does not replace the desktop application's bundled backend or change another project's devShell. Test a community package in its consuming environment before relying on it; this option alone does not establish runtime compatibility.

## Global AGENTS instructions

`programs.codexBase.extraInstructions` is a Nix `lines` option (a string) with an empty default. Home Manager writes the repository's base instructions to the user's global `.codex/AGENTS.md`. When the option is nonempty, it adds a blank line and the extra text after the base. Codex loads this guidance for every project. Define environment-specific policy, such as proxy handling, in a consuming Home Manager module:

```nix
{ ... }: {
  programs.codexBase.extraInstructions = ''
    If this host's proxy blocks a fetch, report the failing URL and status.
  '';
}
```

Definitions of this option merge through the native Nix module system; use `lib.mkBefore` or `lib.mkAfter` when their relative order matters. The portable plugin does not install global instructions.

## Model choice

Home Manager defaults to `gpt-6.2-sol` with medium reasoning and verbosity;
ordinary Plan Mode uses the same model with high reasoning. Formal planning
and independent plan review use `gpt-6.3-astra` / xhigh. The plugin does not
change the main session's model. See the [workflow guide](workflow.md#execution)
for planning prerequisites and the role table, and [client provenance](architecture.md#pinned-client-evidence)
for the public template evidence and its limits.

## Model context defaults

Codex Base leaves `model_context_window` and `model_auto_compact_token_limit` unset and preserves user overrides. Codex's model catalog uses remote, cached, or bundled metadata according to its refresh policy. It prefers `context_window` and falls back to `max_context_window`; a user window override cannot exceed the model maximum.

Improve enables `features.subagent_default_context_limits` when starting its
implementation and review root threads. Subagents of those threads use their
selected model's default context window and auto-compaction threshold. Explicit
limits still apply to the parent threads. Ordinary sessions and their subagents
follow the user's configuration.

The usable budget uses the model's configured percentage, defaulting to 95%. The auto-compaction threshold is the smaller of the configured threshold and 90% of the window. For a 500,000-token window, 475,000 usable tokens and a 450,000 threshold apply only at 95% and without a lower configured threshold. This example is not an account or model promise. Window size does not establish that native context tools are callable.

When the displayed window differs, check in order: the actual executing binary
and version (including a desktop or SSH App Server), selected model, online versus
cached/bundled catalog, effective config and launch overrides, then a new chat
after reloading the runtime. Do not delete user overrides automatically.
The [model manager source](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/models-manager/src/manager.rs)
and [model metadata](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/models-manager/src/model_info.rs)
and [protocol formulas](https://github.com/openai/codex/blob/58a34cdec07973026e933ce8ee6d436df11d22b9/codex-rs/protocol/src/openai_models.rs)
explain this resolution and budgeting; see also the official
[configuration reference](https://learn.chatgpt.com/docs/config-file/config-reference).

Updating a consuming configuration’s `codex-base` input updates its module and
skills. If it overrides `programs.codexBase.package`, the executable follows that
separately selected package and lock. Check both inheritance paths before
assuming a skills update also upgraded Codex.

## Context7 authentication

Context7 supplies public documentation over MCP, Codex's protocol for connecting external tools. Both installations use the same routing skill: Context7 first, an authenticated Context7 fallback if the anonymous result is insufficient, and finally official primary sources. Native configuration can replace a plugin's same-name endpoint. Queries must contain only focused public lookup terms, never secrets or private content.

Anonymous Context7 needs no account. Authentication is optional and belongs to each user; Codex Base never bundles a shared key.

### Plugin-only installation

To retain anonymous-first routing, add a separate OAuth fallback:

```console
codex mcp add context7_auth --url https://mcp.context7.com/mcp/oauth
codex mcp login context7_auth
```

This leaves the plugin's `context7` endpoint unchanged. Context7's official [`npx ctx7 setup --codex`](https://context7.com/docs/clients/codex) command instead creates native authenticated configuration under the same `context7` name and may add agent guidance. That configuration overrides the plugin default. Use it only when authenticated Context7 should be the primary connection rather than a fallback.

### Nix / Home Manager

Point the module at a runtime secret file:

```nix
programs.codexBase.context7ApiKeyFile = /run/secrets/context7-api-key;
```

Keep the plaintext key out of Nix source and the Nix store. Manage the file with a secret manager such as SOPS or agenix. Home Manager retains anonymous `context7` and adds `context7_auth`, whose wrapper reads the file and passes `CONTEXT7_API_KEY` to the local MCP server.

### Verify authentication

After either change, [reload the runtime](../README.md#reload-after-an-update) and run `codex mcp list --json`. Registration alone does not prove that the credential works. For a one-time diagnostic, ask Codex to use `context7_auth` for a focused public documentation lookup. An `auth_status` of `unsupported` is normal for the Nix stdio adapter because Codex does not manage its API-key authentication.

An authentication prompt opened by anonymous Context7 pauses that tool call; it is not evidence that the authenticated fallback ran. Resolve or dismiss the prompt so the call can return and routing can continue.

## Reverting runtime settings

Preserve unrelated configuration and restore `plan_mode_reasoning_effort` to its previous value. Explicitly set `context_management.experimental_mode`, `code_mode.enabled`, and `default_mode_request_user_input` to `false` when disabling these features. Deleting keys from an overlay or reverting source does not remove values already persisted in `config.toml`.

Home Manager users must also reverse the managed overlay before activation, or activation will set the managed values again. Follow the [reload instructions](../README.md#reload-after-an-update) after changing the effective configuration.

When rolling back to a version that supports `code_mode_mcp_result_dedup`, restore its previous value or remove it if it was absent. For Codex 0.170.0, first remove the managed injection and restore the previous package and configuration. Then delete the key from the effective `CODEX_HOME/config.toml` and Home Manager's `$HOME/.codex/config.toml`, editing both when the paths differ. Keep unrelated settings. Strict configuration rejects the key even when set to `false`. Re-read the files and verify that `codex --strict-config app-server` answers `initialize` successfully and exits 0 after its input closes.

## Preserving user configuration

Home Manager merges its managed values and preserves unrelated user tables, custom MCP entries, and context-window overrides. Updates do not automatically remove user-customized entries.

Home Manager no longer supplies `personality`. Codex 0.177.3 still accepts
`friendly` and `pragmatic`, but they no longer select a writing style. The
merge helper preserves an existing user value; removing the managed default
does not clean up an actual Home or add a migration step.
