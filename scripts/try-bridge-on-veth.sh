#!/usr/bin/env bash
# Runs the bridge tests on four veth pairs against a bridge: a check of
# the multi-port harness without a device or a cable.
#
#   [DUT=sim|avb-bridged] [FAULT=NAME] [PICS=FILE] [AVB_BRIDGED=PATH] [GPTPD=PATH] \
#   [AVB_BRIDGED_ARGS="..."] \
#       scripts/try-bridge-on-veth.sh [BRIDGE_PORTS] [-- TEST...]
#
# It runs itself in user, network and mount namespaces of its own
# (unshare, no sudo needed), with four veth pairs in them: tester0 to
# tester3, each joined to dut0 to dut3. Nothing touches the computer's own
# network, and everything is gone when it ends.
#
# The DUT is the simulated bridge (`bridge_ports sim-dut`, the default)
# with FAULT if given, or a Linux AVB Bridge: the kernel's bridge br0 of
# dut0 to dut3, with avb-bridged running MSRP and MVRP on it. gptpd needs
# hardware time stamps, which a veth does not have; if it will not run,
# a stand-in writes gptpd's status file with every port up and
# asCapable, so that avb-bridged takes no port as a boundary for want of
# gPTP. The gPTP tests then see no gPTP from the bridge at all.
# AVB_BRIDGED_ARGS are avb-bridged's own options (--watch-only by
# default); give --robotics, without --watch-only, for the Robotics tests.
#
# BRIDGE_PORTS is the example of tslan-cert-suites that runs tests on
# several ports (target/debug/examples/bridge_ports); TEST goes to it,
# such as ROBO-05.1. Needs ip, and unshare from util-linux.
set -euo pipefail

if [[ -z ${TSLAN_ROOTLESS:-} ]]; then
    exec env TSLAN_ROOTLESS=1 unshare --user --map-root-user --net --mount "$0" "$@"
fi
# sysfs shows the network namespace of whoever mounted it, so mount this
# namespace's own, where the harness and avb-bridged find the ports.
mount -t sysfs sysfs /sys
# A /run of this namespace's own, for gptpd's and avb-bridged's files.
mount -t tmpfs tmpfs /run

tool=target/debug/examples/bridge_ports
if (($#)) && [[ $1 != -- ]]; then
    tool=$1
    shift
fi
[[ ${1:-} == -- ]] && shift
tool=$(realpath "$tool")
out=${OUT:-tslan-cert-results/bridge-veth}
mkdir -p "$out"
out=$(realpath "$out")

pids=()
cleanup() {
    for pid in "${pids[@]}"; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT

# Quiet links: no IPv6 chatter from the ports or the bridge.
sysctl -qw net.ipv6.conf.all.disable_ipv6=1 2>/dev/null || true
sysctl -qw net.ipv6.conf.default.disable_ipv6=1 2>/dev/null || true
# Four queues a side, as avb-bridged's mqprio wants on a bridge port.
for port in 0 1 2 3; do
    ip link add "tester$port" numtxqueues 4 numrxqueues 4 type veth \
        peer name "dut$port" numtxqueues 4 numrxqueues 4
done

case ${DUT:-sim} in
sim)
    for port in 0 1 2 3; do
        ip link set "tester$port" up
        ip link set "dut$port" up
    done
    "$tool" sim-dut --ports dut0,dut1,dut2,dut3 ${FAULT:+--fault "$FAULT"} \
        ${PICS:+--pics "$PICS"} >"$out/dut.log" 2>&1 &
    pids+=($!)
    ;;
avb-bridged)
    bridged=${AVB_BRIDGED:-avb-bridged}
    # avb-bridged runs tc and nft, which an ordinary user's PATH may
    # leave out.
    PATH=$PATH:/usr/sbin:/sbin
    ip link add br0 type bridge
    ip link set br0 up
    for port in 0 1 2 3; do
        ip link set "dut$port" master br0
        ip link set "dut$port" up
        ip link set "tester$port" up
    done
    mkdir -p /run/gptpd /run/avb-bridged
    gptp_running=
    if [[ -n ${GPTPD:-} ]]; then
        "$GPTPD" --bridge br0 --status /run/gptpd/status dut0 dut1 dut2 dut3 \
            >"$out/gptpd.log" 2>&1 &
        gptpd_pid=$!
        sleep 3
        if kill -0 "$gptpd_pid" 2>/dev/null; then
            pids+=("$gptpd_pid")
            gptp_running=1
        else
            echo "gptpd stopped: see $out/gptpd.log"
        fi
    fi
    if [[ -z $gptp_running ]]; then
        echo "gPTP: a stand-in status file, every port up and asCapable"
        (
            while true; do
                {
                    echo "gptpd stand-in for a veth trial, process $BASHPID, up"
                    echo "ports"
                    for port in 0 1 2 3; do
                        echo "  dut$port up, asCapable"
                    done
                } >/run/gptpd/status.new
                mv /run/gptpd/status.new /run/gptpd/status
                sleep 1
            done
        ) &
        pids+=($!)
    fi
    # Word splitting is wanted: the variable holds several options.
    # shellcheck disable=SC2086
    "$bridged" --bridge br0 ${AVB_BRIDGED_ARGS---watch-only} --gptp-status /run/gptpd/status \
        --status /run/avb-bridged/status --streams /run/avb-bridged/streams \
        >"$out/dut.log" 2>&1 &
    pids+=($!)
    ;;
*)
    echo "DUT is sim or avb-bridged, not $DUT" >&2
    exit 2
    ;;
esac
sleep 2

status=0
"$tool" run --ports tester0,tester1,tester2,tester3 ${PICS:+--pics "$PICS"} "$@" || status=$?
if [[ -f /run/avb-bridged/status ]]; then
    cp /run/avb-bridged/status "$out/avb-bridged.status"
fi
echo "the DUT's log: $out/dut.log"
exit "$status"
