# Pipe Studio design notes

An operator opening a failed pipeline should be able to locate the failed
block, read the relevant code and decide whether another start is safe.
The interface should support that decision even when no AI agent is connected.

## Two decisions

1. **Keep the pipeline in context.** Align the graph and editor with a
   persistent run inspector on wide screens. Make a failed stage reachable
   from the run. Use space for identifiers, timings and revision state.
   On a phone, keep navigation to the run close to the selected pipeline.
2. **Review real components across states.** Use the same markup and CSS in
   [Storybook](../storybook/README.md) and Studio. Reserve color for state,
   selection and actions. Pair it with text. Inspect empty, live, failed,
   held and read-only states at narrow and wide widths.

## Why this matters for migrations

A [Mage scheduler report](https://github.com/mage-ai/mage-ai/issues/5621)
describes an installation where pipelines stopped advancing. The discussion
also records a reported fix for one cause. A [community discussion](https://www.reddit.com/r/dataengineering/comments/1allnm9/)
mentions lost edits and concerns about complex graphs alongside positive
production experiences. These are examples, not a survey of Mage users.
For Pipelark, the design priority is distinguishing a busy worker, a failed
block and a run with an unknown outcome before an operator retries.

## Ten design discussions on X

Selected for actionable advice, counterarguments and relevance to an
operations tool. Replies are qualitative feedback, not a vote or benchmark.
The product uses its own visual assets and components.

| Discussion | What the discussion changed |
| --- | --- |
| [Tobia Donadon on repeated layouts](https://x.com/tobiadonadon_/status/2106432288686850124) | Start from the actual pipeline task. Replies about copying designers informed the decision to keep the existing bird and build an original layout. |
| [Double ASA on glass effects](https://x.com/double_asa/status/2137569493551296690) | A [reply about disappearing strokes](https://x.com/0D7P7/status/2137585774669525148) illustrates why graph borders and selection need stable contrast. |
| [Ritoja Dey on visual audits](https://x.com/DeyRitoja/status/2125240522369540265) | A [reader suggested reference images](https://x.com/sonuv_dev/status/2125244534561128900). Compare actual captures at the same viewport after changes. |
| [Rex Wong on layout foundations](https://x.com/rexan_wong/status/2019875823713677538) | [Feedback on reusable foundations](https://x.com/PiticVic/status/2020150830670790691) supports sharing controls and typographic roles. |
| [Stretchcloud on style rules](https://x.com/stretchcloud/status/2136119708600635687) | A [question about consistency beyond the first screen](https://x.com/lydra28/status/2136135162815766957) led to separate history, settings and recovery previews. |
| [Miles Deutscher on references](https://x.com/milesdeutscher/status/2101099200780116104) | A [reply favored specific examples](https://x.com/MacroBombastic/status/2101109593262948525). Describe an operator tracing a failure instead of asking for a polished dashboard. |
| [Loc Nguyen on design systems](https://x.com/LOCNGUY88109534/status/2127270700025369083) | [A measurable review](https://x.com/balon_f3/status/2127286500169814325) and [a limited palette](https://x.com/OneDollarStock/status/2127354578760843518) are more useful than styling each screen independently. |
| [Rino de Boer on familiar patterns](https://x.com/RinodeBoer/status/2056277105030349045) | [A counterpoint about accepting first drafts](https://x.com/JustinFerriman/status/2056368201710387635) helped separate useful conventions from visual noise. Keep recognizable tabs, lists and buttons. |
| [Putri Karunian on visual drift](https://x.com/putrikarunian/status/2132596765929181502) | The discussion of teams reviewing generated drafts supports one shared catalog for people and coding agents. |
| [Alex Kehr on component previews](https://x.com/alexkehr/status/2019859161329414329) | Review individual controls in isolation and check them inside the full application. The technique transfers from native previews to Storybook. |
