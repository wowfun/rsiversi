# rsi-workspace-review-ui

This ordinary Application contribution renders the read-only workspace-review
API in the existing TUI, browser and desktop surface registry. Every action
reads the authorized header through the existing surface controller’s Session
handle. Request payloads cannot substitute a workspace or conversation. Registry action
and view lifetimes fence reads. Opening the surface shows its scope summary
without calling the workspace-review API; once a presentation runs an inspection
action, target invalidations refresh that selected operation until the
presentation closes. No model call or execution starts on inspection.

The empty view reports when a comparison is unavailable. A finished comparison
with no captured files confirms zero text changes only when coverage is complete.
Partial comparisons show their omissions, including a non-Git workspace, and
show line counts only for captured changes. Lists with recorded intervals
describe temporal comparisons and scope exclusions.
An unfinished review shows its status in the running Host. A completed capture
with observed changes supplies file counts and an end time.
Review workspace changes reads the latest comparison, including a pending
review in this Host. Browse changed turns lists committed comparisons in
newest-first order and remains available after restart. The file-list
action opens a finished review with recorded changes. Each
action reads at most one API page. Views retain at most 32 summaries, 16 file
names or 12 KiB of diff text;
continuation cursors advance only over displayed content. Diff text is plain code,
never HTML, and paths do not invoke a shell or external editor.
