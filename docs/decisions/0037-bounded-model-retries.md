# 0037. Retry transient model failures automatically

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

Mote reads README successfully. While the model generates the edit, the connection drops. [Decision 0036](0036-whole-response-before-dispatch.md) guarantees that this interrupted response ran no tools. The accepted read result is still available. Requiring the user to restart the request would interrupt work that Mote can resume on its own.

## Decision

The model layer identifies transient failures. The agent loop automatically retries the current model request a limited number of times and reports each retry through session progress. Each attempt belongs to the same step. Reuse accepted results and never replay tools as part of a retry.

Cancellation takes priority, including during the wait between attempts. If the failure is permanent or the retry limit is reached, report the failure and stop retrying.

## Consequences

A brief outage can resolve without user intervention. Extra requests can add latency and cost. Keep the retry count and backoff timing as implementation choices. Provider integrations must respect the loop’s limit.

When integrating a provider, interrupt generation after a completed read. Check that the read runs once, the user sees the retry and only the successful response supplies calls. Cancel during the wait and verify that no new request starts.
