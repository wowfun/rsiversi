# rsi-lsp-ui

The product language UI adapts the independent `rsi-lsp` provider to ordinary
Service extensions in TUI, Web and Desktop. Its activation requires the UI
registry and language provider. Its actions additionally require a native Session
controller and Session service on the actual action target, which is selected
after activation. These are target requirements, not provider-root dependencies.

Opening the empty form uses the existing target without reading a file or
acquiring a workspace lease. A new query takes only the file, line and column
fields. Other actions carry their own inputs. The query form and displayed
results change on explicit actions. Session feed
updates cannot reset the current form, cursor or displayed result. Opening a
location reads the current file under the bound Session's authority. The
viewer checks both endpoints against the current file and shows the path, line,
Unicode column and source. An earlier result can become stale.
It exposes no rename, workspace edit, rollback or editor execution.

A page shows up to 16 locations in server order. Consecutive matches in
one file share a path heading and one-based UTF-16 column labels. Open and
Repeat actions serialize the displayed locations and query directly. A page
can end early for long paths to fit the shared encoded view including escaped
filenames and the actions that open them. Simple fenced hover snippets appear
as plain code. Mixed hover content stays literal.

Only a result with a continuation retains its exact normalized data. Hover,
empty and single-page reads cannot evict another query's continuation.
Pagination reads the retained data without contacting the server. Each UI
provider keeps at most 64 such results and evicts the oldest on insertion. A cursor is bound to the actual
Session, workspace and language provider generation. An expired or mismatched
cursor produces a visible failure; it never silently reruns a query. Repeat query
explicitly obtains a new result from current files. Opening a location still reads
and validates the current file.

Service UI read failures produce a bounded visible failure view with an explicit
New language query action. Target retirement still cancels the action. A failed
read is not reported as an empty successful query or silently retried.

Source actions require the target's bound `SessionSourceContract`, not an unscoped
root Session service. It checks current Use and fixes one execution lease for the
finite action. Query workers retain that source lifetime after waiter cancellation.
Result cursors also bind the exact execution lease generation; reconnect cannot
reuse cached locations from another target provider. The export binder retains a
lease across actions only while its original delegation and provider remain valid.
