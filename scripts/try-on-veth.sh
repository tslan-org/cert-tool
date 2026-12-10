#!/usr/bin/env bash
# Runs tslan-cert on a virtual link against a DUT: a check of the
# network-port harness without a device or a cable.
#
#   [DUT=ptp4l|sim] [FAULT=NAME] [PICS=FILE] scripts/try-on-veth.sh [TSLAN_CERT] [-- RUN_ARGUMENTS...]
#
# As root, it makes two network namespaces, tslan-tester and tslan-dut,
# joined by a veth pair. As any other user, it runs itself in user,
# network and mount namespaces of its own instead (unshare, no sudo
# needed), with both ends of the veth pair in them. Either way nothing touches the
# computer's own network, and everything is gone when it ends.
#
# The DUT is ptp4l (the default, from linuxptp), which has no ATDECC, or
# the tester's own simulated device (`tslan-cert sim-dut`), with FAULT and
# PICS if given. TSLAN_CERT defaults to target/debug/tslan-cert;
# RUN_ARGUMENTS go to `tslan-cert run`, such as test IDs. Needs ip, and
# unshare from util-linux when not run as root.
#
# A veth has no hardware clock, so both ends run on software time
# stamps: good for trying tslan-cert, not for certifying. The DUT's log
# is left in the results folder.
set -euo pipefail

if ((EUID != 0)) && [[ -z ${TSLAN_ROOTLESS:-} ]]; then
    exec env TSLAN_ROOTLESS=1 unshare --user --map-root-user --net --mount "$0" "$@"
fi
rootless=${TSLAN_ROOTLESS:-}
if [[ -n $rootless ]]; then
    # sysfs shows the network namespace of whoever mounted it, so mount
    # this namespace's own, where tslan-cert finds its interfaces.
    mount -t sysfs sysfs /sys
fi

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
# The DUT's log and configuration go beside the results, not among them,
# so that the results folder holds the bundle and nothing else.
dut_files=$out-dut
mkdir -p "$dut_files"

tester=tslan-tester
dut=tslan-dut
dut_pid=

# In a namespace's shell: `in_tester COMMAND...` and `in_dut COMMAND...`.
if [[ -n $rootless ]]; then
    in_tester() { "$@"; }
    in_dut() { "$@"; }
else
    in_tester() { ip netns exec "$tester" "$@"; }
    in_dut() { ip netns exec "$dut" "$@"; }
fi

cleanup() {
    if [[ -n $dut_pid ]]; then
        kill "$dut_pid" 2>/dev/null || true
        wait "$dut_pid" 2>/dev/null || true
    fi
    if [[ -z $rootless ]]; then
        ip netns del "$tester" 2>/dev/null || true
        ip netns del "$dut" 2>/dev/null || true
    fi
}
trap cleanup EXIT

if [[ -n $rootless ]]; then
    ip link add tester0 type veth peer name dut0
    ip link set tester0 up
    ip link set dut0 up
else
    ip netns add "$tester"
    ip netns add "$dut"
    ip link add tester0 netns "$tester" type veth peer name dut0 netns "$dut"
    ip -n "$tester" link set tester0 up
    ip -n "$dut" link set dut0 up
fi

case ${DUT:-ptp4l} in
sim)
    in_dut "$tool" sim-dut --port dut0 ${FAULT:+--fault "$FAULT"} ${PICS:+--pics "$PICS"} \
        >"$dut_files/dut.log" 2>&1 &
    dut_pid=$!
    ;;
ptp4l)
    # linuxptp's gPTP.cfg, with a neighbor delay threshold that software
    # time stamps meet.
    config="$dut_files/ptp4l.cfg"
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
    in_dut ptp4l -i dut0 -S -f "$config" -m >"$dut_files/dut.log" 2>&1 &
    dut_pid=$!
    ;;
*)
    echo "DUT is ptp4l or sim, not $DUT" >&2
    exit 2
    ;;
esac
sleep 2

status=0
in_tester "$tool" run --port tester0 --out "$out" ${PICS:+--pics "$PICS"} "$@" || status=$?
echo "the DUT's log: $dut_files/dut.log"
exit "$status"
