# DEV-1360 design pilot: Agents page

Same content in three rough previews (mock-a/b/c at 1440 and 390 px).

- **A, stacked with a one-line strip.** Running now first, then Queue, then "Why work waits" as one closed line with counts per reason, then History with its filters in one wrapping row. Reads top-down in the order of importance. Weakness: seven filter controls make a long row that wraps; on a phone they need a two-column grid.
- **B, status line on top, Running and Queue side by side.** Most compact, but the why-work-waits line comes first again (the owner's complaint), the queue column is narrow for long wait reasons, and the side-by-side split stacks on a phone anyway. Hiding filters behind a "Filters" button costs a click each time.
- **C, the ticket trace.** History filtered to one ticket becomes "Jobs on DEMO-1 and its sub-tickets", oldest first, with profile, runner, provider/model, duration, outcome, cost and a T3 thread or job-log link. The single-line grid breaks at 390 px: each row needs two lines.

**Chosen:** A for the page, C for the trace, with two-line trace rows (when, ticket, outcome, cost; then profile, runner, model, duration, link), and filters in a 2-column grid on phones.
