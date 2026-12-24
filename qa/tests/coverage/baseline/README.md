# Coverage Baseline

Place baseline snapshots here for soft-gate comparisons.

Expected default file:
- `coverage-baseline.json`

If the file is missing, regression comparison is skipped.

Regenerate the baseline when the rules for a field's status change. Percentages computed with different
rules cannot be compared, so the check would report a false drop, or hide a real one.
