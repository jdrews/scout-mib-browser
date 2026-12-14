# Vendored SNMP recordings

Test fixtures for `tests/snmprec_recordings.rs`: real-world-shaped SNMP
walk recordings served by [snmpsim](https://github.com/et-nd/snmpsim)
(community = filename stem).

- `arista.snmprec` — 75 records. Exercises padded GetBulk responses
  (RFC 3416 §4.2.3) and a Counter64 ≥ 2^63 (9-octet BER form), both of
  which silently truncated walks in earlier versions.
- `apc_ups.snmprec` — 613 records. Clean mixed-type walk (counters,
  gauges, strings, IPs) of an UPS agent.

## Provenance and license

Vendored verbatim from
[DataDog/integrations-core](https://github.com/DataDog/integrations-core),
`snmp/tests/compose/data/`, at commit `7f18281ffb1d` (2026-12-11).

Copyright (c) Datadog, Inc. — licensed under the **BSD 3-Clause
License**; the full license text is in `LICENSE.integrations-core`
alongside these files. These are synthetic test fixtures (lorem-ipsum
device data), not real device captures.

Scout's own sources remain MIT-licensed; this directory's contents
carry the BSD 3-Clause terms above.
