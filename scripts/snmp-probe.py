#!/usr/bin/env python3
"""Ask one mock agent a single SNMP Get, and report whether it answered.

The portable replacement for `snmpget` in scripts/e2e-harness.mjs: net-snmp is
installed on the Linux CI image and on most Linux dev boxes, and on nowhere
else. pysnmp is already a snmpsim dependency, so this probe costs no install
step.

Exit codes (the harness branches on them):
  0  the agent answered (any PDU: a noSuchName reply still proves it is up)
  1  no answer yet, keep polling
  2  probe unusable (pysnmp missing, or its API moved) - the harness falls
     back to a fixed grace period, matching the old `sleep 3` behavior

Usage:
  python3 scripts/snmp-probe.py --port 11611 --oid 1.3.6.1.2.1.1.5.0
"""

import argparse
import sys


def main() -> int:
    ap = argparse.ArgumentParser(description="One-shot SNMP Get readiness probe")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--oid", required=True)
    ap.add_argument("--community", default="public")
    ap.add_argument("--timeout", type=float, default=2.0)
    args = ap.parse_args()

    try:
        import asyncio

        from pysnmp.hlapi.asyncio import (
            CommunityData,
            ContextData,
            ObjectIdentity,
            ObjectType,
            SnmpEngine,
            UdpTransportTarget,
            get_cmd,
        )
    except Exception as exc:  # noqa: BLE001 - any import shape change is "unusable"
        print(f"pysnmp probe unavailable: {exc}", file=sys.stderr)
        return 2

    async def run():
        transport = await UdpTransportTarget.create(
            (args.host, args.port), timeout=args.timeout, retries=0
        )
        return await get_cmd(
            SnmpEngine(),
            CommunityData(args.community, mpModel=1),  # 1 = v2c
            transport,
            ContextData(),
            ObjectType(ObjectIdentity(args.oid)),
        )

    try:
        error_indication, error_status, _error_index, var_binds = asyncio.run(run())
    except Exception as exc:  # noqa: BLE001 - API drift must not fail the suite
        print(f"pysnmp probe unavailable: {exc}", file=sys.stderr)
        return 2

    if error_indication is None:
        rendered = ", ".join(f"{vb[0].prettyPrint()} = {vb[1].prettyPrint()}" for vb in var_binds)
        print(f"{args.oid} = {rendered}" if rendered else f"{args.oid} answered")
        return 0

    print(f"no answer from {args.host}:{args.port}: {error_indication}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
