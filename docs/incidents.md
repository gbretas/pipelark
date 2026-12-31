# Incident center

The health bar under the Pipe Studio header shows how many pipelines need
attention. Select a count to open **Run overview** filtered to that type.
The same incidents appear there under **Incidents**, with the uncertain
runs first.

| Type | Meaning | First step |
| --- | --- | --- |
| **Live alerts** | A live run stalled, started late, passed its usual P95 or lost its controller | Read the warning in **Live monitor** before stopping it |
| **Failed** | The latest recorded run failed and the pipeline is not running again | Open the failed block and check what it already wrote |
| **No result** | A start has no outcome in recent history and no matching live run | [Investigate the missing result](history.md#investigate-a-missing-result) |
| **On hold** | Scheduled starts wait for a review | Reconcile the destination, then [release the hold](teams.md#manage-a-local-schedule) |
| **Plan issues** | The plan is not runnable, or the last source check found a problem | Review the plan or open the block |

A pipeline can count under more than one type. Plan issues have their own
count and do not raise the number of pipelines that need attention.

## What the bar knows

The bar sends no requests. It reads what the tab already has.

| Data | When it updates |
| --- | --- |
| Plan issues | Opening or reloading the workspace |
| Source issues | **Check sources** |
| Status and schedule hold of the selected pipeline | Studio's regular polling |
| Runs of every visible pipeline | While **Run overview** is open |

Until you open **Run overview**, the bar says **Recent runs not checked**.
After you close it, the bar keeps that result and shows when it was checked.
Reopen the overview for current data. Reloading the page clears it.

**No known run incidents** covers up to 50 recent events and the live runs
at that time. It does not confirm a delivery. Holds on other pipelines appear
only after you select them. With [team access](teams.md), only
pipelines you can view are counted.

Incidents are derived from current data. They have no owner, acknowledgement
or stored history, and disappear when the condition clears or the event leaves
the window. Use [run alerts](alerts.md) to be notified while Studio is closed.
