#!/usr/bin/env bash
# Runs tslan-cert on a virtual link against a DUT: a check of the
# network-port harness without a device or a cable.
#
#   sudo [DUT=ptp4l|sim] [FAULT=NAME] scripts/try-on-veth.sh [TSLAN_CERT] [-- RUN_ARGUMENTS...]
#
# The DUT is ptp4l (the default, from linuxptp), which has no ATDECC, or
# the tester's own simulated device (`tslan-cert sim-dut`), with FAULT if
# given. TSLAN_CERT defaults to target/debug/tslan-cert; RUN_ARGUMENTS go
# to `tslan-cert run`, such as test IDs. Needs root and ip. Makes two
# network namespaces, tslan-tester and tslan-dut, joined by a veth pair,
# and removes them when done, so nothing touches the computer's own
# network.
#
# A veth has no hardware clock, so both ends run on software time
# stamps: good for trying tslan-cert, not for certifying. The DUT's log
# is left in the results folder.
set -euo pipefail

tool=target/debug/tslan-cert
if (($#)) && [[ $1 != -- ]]; then
    tool=$1
    shift
fi
[[ ${1:-} == -- ]] && shift
tool=$(realpath "$tool")
out=${OUT:-tslan-cert-results/veth}
mkdir -p "$out"
out=$(realpath "$out")

tester=tslan-tester
dut=tslan-dut
dut_pid=

cleanup() {
    if [[ -n $dut_pid ]]; then
        kill "$dut_pid" 2>/dev/null || true
        wait "$dut_pid" 2>/dev/null || true
    fi
    ip netns del "$tester" 2>/dev/null || true
    ip netns del "$dut" 2>/dev/null || true
}
trap cleanup EXIT

ip netns add "$tester"
ip netns add "$dut"
ip link add tester0 netns "$tester" type veth peer name dut0 netns "$dut"
ip -n "$tester" link set tester0 up
ip -n "$dut" link set dut0 up

case ${DUT:-ptp4l} in
sim)
    ip netns exec "$dut" "$tool" sim-dut --port dut0 ${FAULT:+--fault "$FAULT"} \
        >"$out/dut.log" 2>&1 &
    dut_pid=$!
    ;;
ptp4l)
    # linuxptp's gPTP.cfg, with a neighbor delay threshold that software
    # time stamps meet.
    config="$out/ptp4l.cfg"
    cat >"$config" <<'EOF'
[global]
gmCapable               1
priority1               248
priority2               248
logAnnounceInterval     0
logSyncInterval         -3
syncReceiptTimeout      3
neighborPropDelayThresh 10000000
min_neighbor_prop_delay -20000000
assume_two_step         1
path_trace_enabled      1
follow_up_info          1
transportSpecific       0x1
ptp_dst_mac             01:80:C2:00:00:0E
network_transport       L2
delay_mechanism         P2P
EOF
    ip netns exec "$dut" ptp4l -i dut0 -S -f "$config" -m >"$out/dut.log" 2>&1 &
    dut_pid=$!
    ;;
*)
    echo "DUT is ptp4l or sim, not $DUT" >&2
    exit 2
    ;;
esac
sleep 2

status=0
ip netns exec "$tester" "$tool" run --port tester0 --out "$out" "$@" || status=$?
echo "the DUT's log: $out/dut.log"
exit "$status"
