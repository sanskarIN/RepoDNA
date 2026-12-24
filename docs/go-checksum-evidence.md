# Go checksum evidence

RepoDNA reports separately whether a go.sum row was observed for a module archive
or for its go.mod metadata. It checks bounded record syntax, not digest
authenticity. Missing, malformed, unsupported or conflicting evidence does not
imply absence in an installed dependency set.

Older reports counted both row kinds as pins, after stripping the /go.mod
suffix. New reports do not infer selected versions, duplicate selected versions,
or missing lockfile entries from go.sum; its module versions may be historical,
transitive, or metadata-only. The existing package inventory remains available
for actual lockfile ecosystems; Go manifest declarations are unchanged.
