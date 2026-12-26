# 0030. Let the extension host discover providers by capability

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A test runner can make its running jobs available to Work Dock, a replacement dashboard and a headless extension such as Goal. Registering directly with Work Dock would make the runner depend on one consumer and require coordination when it loads first.

The [local Pi extensions](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-communication.md#local-pi-extensions) use events to collect providers. The [Pi checks](../../experiments/02-replaceable-services/README.md) show how a lookup that expects an immediate answer can miss a delayed reply.

## Decision

A provider advertises a named capability to the extension host. The host tracks registrations by owner and [session](0028-session-local-communication.md). Any extension in that session can ask which providers offer the capability, including providers that registered before the consumer loaded.

Extensions define the capability’s [exported functions](0027-extension-communication.md) and what their results mean. For example, providers can agree on how to list jobs and stop a particular job. The host needs no knowledge of jobs or dashboards.

## Consequences

Work Dock can combine rows from several providers and direct Stop to the owner of the selected row. Multiple activity providers are expected. The [conflict warning](0008-extension-roles.md) still applies when extensions compete for an exclusive role.

Replacing or removing the dock leaves providers available to other consumers. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check discovery without a dock and with different loading orders. How a running consumer learns about later registrations remains open.
