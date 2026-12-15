{ inputs, self }:
{ config, lib, pkgs, ... }:
let
  cfg = config.programs.codexBase;
  system = pkgs.stdenv.hostPlatform.system;
  packages = self.packages.${system};
  skillRoot = ../plugins/codex-base/skills;
  shellCacheHome = "${config.xdg.cacheHome}/codex-shell";
  shellCacheRule = "d ${builtins.toJSON (lib.replaceStrings [ "%" ] [ "%%" ] shellCacheHome)} 0700 - - - -";
  writableRoots = lib.unique ([ shellCacheHome ] ++ map toString cfg.writableRoots);
  trustedProjects = lib.unique (map toString cfg.trustedProjects);
  githubTokenPath = if cfg.githubTokenFile == null then "" else toString cfg.githubTokenFile;
  context7KeyPath = if cfg.context7ApiKeyFile == null then "" else toString cfg.context7ApiKeyFile;
  githubMcp = pkgs.writeShellScriptBin "github-mcp-server" ''
    set -euo pipefail
    token=""
    token_file=${lib.escapeShellArg githubTokenPath}
    if [ -n "$token_file" ] && [ -r "$token_file" ]; then token="$(tr -d '\n' < "$token_file")"; fi
    if [ -z "$token" ] && [ -n "''${GITHUB_PERSONAL_ACCESS_TOKEN:-}" ]; then token="$GITHUB_PERSONAL_ACCESS_TOKEN"; fi
    if [ -z "$token" ]; then token="$(${pkgs.gh}/bin/gh auth token --hostname github.com 2>/dev/null || true)"; fi
    [ -n "$token" ] || { echo "GitHub token not found in configured file, environment, or gh auth" >&2; exit 1; }
    export GITHUB_PERSONAL_ACCESS_TOKEN="$token"
    exec ${packages.github-mcp-server}/bin/github-mcp-server stdio --toolsets context,issues,pull_requests,repos,users,orgs
  '';
  context7Auth = pkgs.writeShellScriptBin "context7-auth-mcp-server" ''
    set -euo pipefail
    key_file=${lib.escapeShellArg context7KeyPath}
    [ -r "$key_file" ] || { echo "Context7 API key file is not readable: $key_file" >&2; exit 1; }
    key="$(tr -d '\n' < "$key_file")"
    [ -n "$key" ] || { echo "Context7 API key file is empty: $key_file" >&2; exit 1; }
    export CONTEXT7_API_KEY="$key"
    exec ${packages.context7-mcp}/bin/context7-mcp
  '';
  trustedToml = lib.concatMapStringsSep "\n\n" (path: ''
    [projects."${path}"]
    trust_level = "trusted"
  '') trustedProjects;
  managedConfig = pkgs.writeText "codex-base-config.toml" ''
    model = "gpt-6.2-sol"
    model_reasoning_effort = "medium"
    model_verbosity = "medium"
    plan_mode_reasoning_effort = "high"
    sandbox_mode = "workspace-write"
    approval_policy = "on-request"
    web_search = "live"
    mcp_oauth_credentials_store = "file"

    [sandbox_workspace_write]
    writable_roots = ${builtins.toJSON writableRoots}

    [features]
    memories = true
    hooks = true
    context_management.experimental_mode = true
    code_mode.enabled = true
    code_mode_mcp_result_dedup = true
    default_mode_request_user_input = true

    [notice]
    hide_rate_limit_model_nudge = true

    [tui]
    status_line = ["model-with-reasoning", "current-dir", "context-remaining", "five-hour-limit", "weekly-limit", "thread-title"]

    [shell_environment_policy]
    set = { XDG_CACHE_HOME = ${builtins.toJSON shellCacheHome} }

    ${trustedToml}

    [mcp_servers.github]
    command = "${githubMcp}/bin/github-mcp-server"

    [mcp_servers.context7]
    command = "${packages.context7-mcp}/bin/context7-mcp"
    required = false
    startup_timeout_sec = 30
    tool_timeout_sec = 120
    ${lib.optionalString (cfg.context7ApiKeyFile != null) ''

      [mcp_servers.context7_auth]
      command = "${context7Auth}/bin/context7-auth-mcp-server"
      required = false
      startup_timeout_sec = 30
      tool_timeout_sec = 120
    ''}

    [plugins."github@openai-curated"]
    enabled = true
  '';
  mergeConfig = packages.merge-codex-base-config;
  linkSkill = name: { source = skillRoot + "/${name}"; };
in {
  options.programs.codexBase = {
    enable = lib.mkEnableOption "the full Codex Base environment";
    package = lib.mkOption { type = lib.types.package; default = packages.codex; };
    trustedProjects = lib.mkOption { type = lib.types.listOf lib.types.path; default = [ ]; };
    writableRoots = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ (config.home.homeDirectory + "/.codex/memories") ];
    };
    githubTokenFile = lib.mkOption { type = lib.types.nullOr lib.types.path; default = null; };
    context7ApiKeyFile = lib.mkOption { type = lib.types.nullOr lib.types.path; default = null; };
    extraInstructions = lib.mkOption { type = lib.types.lines; default = ""; };
    stopSlop.enable = lib.mkOption { type = lib.types.bool; default = true; };
    ponytail.enable = lib.mkOption { type = lib.types.bool; default = true; };
    mattPocockSkills.enable = lib.mkOption { type = lib.types.bool; default = true; };
    improve.enable = lib.mkOption { type = lib.types.bool; default = true; };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package packages.mcp-nixos pkgs.nodejs_24 pkgs.curl packages.playwright-cli
      (packages.codex-doctor.override { codex = cfg.package; }) ]
      ++ lib.optionals cfg.improve.enable [ (packages.codex-improve.override { codex = cfg.package; }) ];
    home.file = lib.mkMerge [
      {
        ".agents/skills/docs-routing" = linkSkill "docs-routing";
        ".agents/skills/bend-proof" = linkSkill "bend-proof";
        ".agents/skills/benchmark-checklist" = linkSkill "benchmark-checklist";
        ".agents/skills/blast-radius" = linkSkill "blast-radius";
        ".agents/skills/deprecation-and-migration" = linkSkill "deprecation-and-migration";
        ".agents/skills/playwright-cli" = linkSkill "playwright-cli";
        ".agents/skills/stop-slop" = lib.mkIf cfg.stopSlop.enable (linkSkill "stop-slop");
        ".agents/skills/ponytail-review" = lib.mkIf (cfg.ponytail.enable || cfg.improve.enable) (linkSkill "ponytail-review");
        ".agents/skills/ponytail-audit" = lib.mkIf cfg.ponytail.enable (linkSkill "ponytail-audit");
        ".agents/skills/ponytail-debt" = lib.mkIf cfg.ponytail.enable (linkSkill "ponytail-debt");
        ".agents/skills/improve" = lib.mkIf cfg.improve.enable (linkSkill "improve");
        ".codex/AGENTS.md".text = builtins.readFile ../config/AGENTS.md
          + lib.optionalString (cfg.extraInstructions != "") "\n${cfg.extraInstructions}";
        ".codex/rules/baseline.rules".source = ../config/baseline.rules;
      }
      (lib.mkIf cfg.mattPocockSkills.enable (lib.genAttrs [
        ".agents/skills/diagnosing-bugs" ".agents/skills/tdd" ".agents/skills/codebase-design"
        ".agents/skills/grilling" ".agents/skills/handoff" ".agents/skills/domain-modeling"
        ".agents/skills/retro" ".agents/skills/prototype"
        ".agents/skills/writing-for-agents" ".agents/skills/to-questionnaire"
        ".agents/skills/wait-what" ".agents/skills/research" ".agents/skills/triage"
      ] (path: linkSkill (baseNameOf path))))
    ];
    systemd.user.tmpfiles.rules = lib.mkIf pkgs.stdenv.hostPlatform.isLinux [ shellCacheRule ];
    home.activation.codex-base-config = lib.hm.dag.entryAfter [ "writeBoundary" ] (''
      ${lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
        run ${pkgs.systemd}/bin/systemd-tmpfiles --user --create - <<< ${lib.escapeShellArg shellCacheRule}
      ''}
      configFile="$HOME/.codex/config.toml"
      if [ -L "$configFile" ]; then rm -f "$configFile"; fi
      ${mergeConfig}/bin/merge-codex-base-config ${managedConfig} "$configFile"
    '');
  };
}
