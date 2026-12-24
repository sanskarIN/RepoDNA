# Evidence-led maintenance triage

A quality.maintenance-priority finding requires observed recent Git activity
and a size or complexity threshold crossing in an inventoried first-party
source file. Existing thresholds large_file_lines, high_complexity,
hotspot_min_commits and recent_days set the policy.

At most 20 files are selected by recorded recent commits, then captured
function complexity, then relative path. This is not a quality or debt score.
Positive duplication evidence and distinct medium/high-confidence importers
add context. A captured medium/high-confidence file cycle can contribute its
witness length only for files on the closed path, not every file in the
component. No cycle evidence does not mean absence. Test importers do not
measure coverage. Incomplete, shallow or
limited analysis cannot rule out unobserved findings. No commands or analyzed
source code are executed by this rule.

The existing artifact schema and ordinary findings suppression apply.
