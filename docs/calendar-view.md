# Plan a schedule on the calendar

Use the calendar to check when a pipeline will start and to build its repeat
rule. Open **Run → Set schedule** or **Edit schedule**. You need the same
[access and schedule file](teams.md#manage-a-local-schedule) as before.

## Edit a rule

1. Choose a common rule, such as **Mon–Fri**, **Month end** or **Every 2
   weeks**. It fills the **Repeat** fields, which you can still change.
2. Add start times one by one, or open **Fill times at an interval**. For
   example, 09:00 to 17:00 every 2 hours gives five starts. **Replace start
   times** discards the times already in the form.
3. Read the sentence above the preview. It states the rule, times and time
   zone, and warns about skipped months or repeated times.
4. Open **Preview upcoming dates** and select a day to see its start times.
   The buttons below the month build a rule from that day, such as **Skip
   Fridays**, **Monthly on day 8** or **Every 14 days from here**.
5. Choose **Save changes**. Nothing is stored before this step. **Cancel**
   discards the draft.

**Every 2 weeks** starts on the date already in **Starting on**, or today in
the scheduler's time zone. Change that date to move the cycle.

## Simulate from a date

Check a rule against a date that matters, such as a month end, a leap day or
a clock change, before you save it.

1. In the schedule form, open **Simulate from a date**.
2. Pick a **Reference date**. It defaults to today in the scheduler's time
   zone and can be in the past or the future.
3. Read the next ten starts from 00:00 on that date, in scheduler time and
   UTC. The list follows the form as you edit the rule or times.

The simulation reads the draft in the form, including a paused one. It sends
no request, saves nothing and starts nothing. Editing the reference date does
not change the schedule. An **Every N days** rule has no starts before its
**Starting on** date.

With a named time zone, a start time that a clock change skips is left out
and named above the list. A time that occurs twice is listed twice, because
the scheduler starts it twice. A past date shows what the rule matches, not
what ran. Use [backfill](backfill.md) to find missed starts.

## Read upcoming starts

Expand the schedule preview in the **Run** panel. Days with starts are
highlighted, and `×3` means three starts on that day. Select one to list its
times, or use the arrows to change month. The line below the month counts
the starts still ahead in it.

The calendar shows one pipeline at a time and only the times that match its
rule. It does not include queued starts, manual runs or webhooks. A paused or
held schedule still shows its dates, marked as on hold.

## What is checked

| Where | Check |
| --- | --- |
| Form | Day of the month 1–31, interval 1–65535 days, a valid start date and no empty start time. The browser blocks saving until these are fixed. |
| Form | At most 24 start times. **Add time** is disabled at the limit. |
| Server | The complete rule, reserved parameters, access and the saved revision. If someone else changed the schedule, reopen it and edit again. |

Changing the days, times or parameters cancels queued starts. Studio asks
for confirmation first when any are pending.

## Limits

- Rules use the scheduler's local calendar. A clock change can skip or repeat
  a time. Only the simulation shows this, and only with a named time zone.
- The simulation uses the browser's time zone data, which can differ from the
  scheduler's after a recent change in local rules. It ignores queued starts,
  holds, maintenance and time spent waiting for a worker.
- A pipeline has one rule. Combinations such as "Mondays and the last day of
  the month", the second Tuesday, holidays and cron expressions are not
  supported.
- Every start time applies to every matching day. A range cannot cross
  midnight.
- The calendar needs the scheduler's clock or a named time zone. Without
  either, set the dates by hand.
