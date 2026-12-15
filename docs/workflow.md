[简体中文](workflow.zh-CN.md) · [README](../README.md)

# Improve workflow

<a id="overview"></a>

## Overview

Improve is a planning and execution coordination workflow. For a small, clear task, edit directly. For work that needs a reviewed plan, the main path is:

**Clarify and check facts → Review the plan → Authorize → Execute in isolation → Verify and simplify → Independent review → Checkpoint**

A checkpoint is a reviewed, saved commit. Integration and external acceptance are separate steps and require their own authorization and evidence. Planning and review consume usage; they do not guarantee fewer tokens or lower cost.

![Improve workflow overview](assets/codex-base-workflow.svg)

[① Execution lanes](#execution) · [② Verification](#verification)

Use `gpt-6.3-astra` with `xhigh` reasoning in built-in Plan Mode for formal planning. Independent plan reviewers use the same model and effort and may use read-only Default Mode. Verify current metadata, mode and structured questions before planning and before READY. The advisor verifies findings and revises material defects. READY requires formal review and a Ponytail counterexample review on the same revision and baseline. High-risk, cross-permission, lifecycle and reopened plans use another fresh reviewer for the counterexamples. See [configuration](configuration.md#native-codex-configuration) for tool checks.

Improve resolves material choices and presents a complete plan in chat without writing files. After the user accepts it and authorizes implementation, a writable phase can save the plan and execute it. Implementation, audits, and routine lifecycle bookkeeping do not require a new formal plan.

<a id="execution"></a>

## ① Execution lanes

An execution lane selects the implementation root's model and effort. The
connected client reads canonical roles and keeps the same loaded root through
continuation and revision. Use native tools to give each authorized assistant
one task and wait for its completion. The root handles follow-up work and keeps
assistants loaded through freeze. Codex enforces deadlines. Improve stops on a
model change. Sol 6.2 means `gpt-6.2-sol`, Astra 6.3 means `gpt-6.3-astra`,
and Luna means `gpt-6-luna`.
All roles use medium verbosity.

![Execution lane selection](assets/codex-base-routing.svg)

| Lane | Model / effort | Use when |
|---|---|---|
| economy | Luna / low | A limited task has clear boundaries, materials, and checks. |
| standard | Sol 6.2 / medium | Ordinary engineering work. |
| deep | Sol 6.2 / xhigh | Complex or high-risk engineering work. |
| writer | Astra 6.3 / xhigh | Writing has settled materials and conclusions and can be accepted independently. |

If missing or conflicting facts prevent accurate writing, writer stops the
affected work and reports the gap. Atomic code and documentation stay in one
engineering task. Scout (Sol 6.2/medium) reports sources and unresolved evidence
gaps. Scout and visual (Astra 6.3/xhigh) observe within the implementation team's
shared workspace-write authority. They are not separate read-only sandboxes. Formal
reviewer (Astra 6.3/high) starts in a fresh local read-only root; its descendants
inherit that boundary, with verified read-only external tools and image access.
Implementation shares 300k native rollout units; review has its own 100k.
Reminders are 150k/75k/30k and 50k/25k/10k remaining respectively. These are native
accounting units, not context length or a strict zero-overshoot promise.
See [architecture](architecture.md#executor-routing) and [new-task usage](improve-lifecycle.md).

Examples:

- **Ordinary engineering:** a reviewed plan selects standard, identifies paths and checks, and sends the result to independent review.
- **Settled writing:** a plan supplies writer with facts, conclusions, audience, terminology, paths, and acceptance. Writer stops affected work and reports missing or conflicting facts when they prevent accurate writing.
- **Original image analysis:** visual receives the original and collection evidence, then returns observations with locations and uncertainty to the executor and reviewer.

<a id="verification"></a>

## ② Verification

The plan chooses verification separately from the execution lane. Run the tests needed for the change, verify and simplify each implementation step, and independently review the candidate. Review and checkpoint bind to the candidate and required evidence. Changed inputs can invalidate approval. Before capture, require each descendant's latest native completion to match its turn history and confirm that background terminals and writes have stopped. Keep the implementation root loaded during independent review. Lost connection or root stops the task without a new budget. Permission to review does not itself authorize a commit, integration, push, or publication.

Choose authorized external write tools that complete the write during the call. Stop and preserve evidence if the effect is uncertain. The controller confirms evidence of write effects before capture, review and close.

Before READY, the existing independent plan review traces the hardest acceptance case: operator authority → fixed inputs → artifacts and candidate binding → failure handling → final judge. Finish generation, confirm stopped agents and terminals, capture, check synchronization in the frozen Git workspace, export, then build/test outside the candidate. A package built before capture needs verified unchanged-input binding or a rebuild from the export. For bootstrap upgrades, distinguish the installed tool and its permissions from candidate-delivered capabilities; keep this run's executable, coordinator and roles fixed. A candidate cannot supply a missing capability needed to accept itself.

For model-backed behavior, select source/configuration evidence, existing events, static scenarios, offline protocol fixtures and builds without model calls. Do not launch dedicated subscription-consuming A/B, smoke, real-child, end-to-end, budget-limit or prompt experiments. Observe live behavior during otherwise required normal work; record unobserved behavior as `NOT RUN`. This leaves other verifiable work available, while required capabilities and gates still need their own evidence. A specified freeze procedure alone does not establish observed termination.

Review covers exactly `scope` and the plan's required evidence IDs; only
explicitly declared deferred acceptance may remain pending. A native-confirmed
failed/interrupted implementation can also be submitted with a budget_exhausted,
timed_out, cancelled or failed outcome, after the same connection, loaded-root,
freeze, candidate/scope and current PASS evidence checks. Unknown/running turns,
invalid completed reports and executor STOPPED do not qualify. Only a normally
completed valid independent APPROVE with unchanged inputs grants approval.

Failed turns and active cancellations retain bounded raw/parsed reports,
diagnostics, native status/errors and last known usage. Cancellation grants no
approval. Missing terminal confirmation or trustworthy final usage remains
explicitly unknown. For another review, organize `dossier.notes` as verified
facts with sources, unresolved questions, and candidate/input changes. The new
reviewer receives current validated evidence and only the immediately preceding
review snapshot, then makes an independent judgment. See the
[connected workflow](../src/improve/references/closing-the-loop.md).

![Verification paths](assets/codex-base-verification.svg)

Two conditional paths can both apply:

- **Visual:** when original-image analysis is needed, provide the original and collection evidence. The observing role returns observations with locations and uncertainty for implementation and review. It does not collect screenshots or replace independent review.
- **Bend:** Bend 2 is a language and tool for formal proofs of selected properties. When the plan selects proof work for an actual Bend implementation, `bend-proof` supplies evidence for specified properties and coverage limits to review. It supplements tests and independent review; it does not prove Rust, compilers, binaries, or the runtime environment. Neither installation automatically installs Bend or Lean, and the workflow does not migrate code to Bend to demonstrate proof capability.
