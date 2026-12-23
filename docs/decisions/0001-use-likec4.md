# 0001. Maintain architecture diagrams with LikeC4

Status: Superseded — LikeC4 removed by project-owner decision, 2026-12-23
Date: 2026-12-16
Decision maker: Kaleb

## Context

Mote's research and design phase needs architecture diagrams that can evolve in Git. Several views should share component identities and relationships as the design changes.

## Decision

Use LikeC4 to maintain a shared architecture model and its views in the repository. Keep rationale and open questions in Markdown, with an interactive local preview and generated Markdown fallback. This records the diagram tooling choice; the component architecture remains a draft.

Mermaid remains useful for small standalone explanations. D2 was considered for individual diagrams, Structurizr for a C4-oriented model, and Excalidraw for exploratory sketching. LikeC4 was selected for shared-model views and interactive exploration.

## Consequences

Component changes can propagate across views, and model validation can run in CI. The documentation workflow gains a Node dependency and a DSL to maintain. Validation checks the diagram model, not whether the implementation matches the architecture; keeping it current still requires updating it alongside design changes.

On 2026-12-23 the project owner decided to remove LikeC4 and its diagram workflow from Mote. This record remains as history; no replacement decision record was needed because no architecture choice replaced it.
