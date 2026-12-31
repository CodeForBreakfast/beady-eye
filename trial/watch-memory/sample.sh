#!/usr/bin/env bash
# Records the memory of a running `bdi watch` every INTERVAL seconds for
# DURATION seconds. It only reads, from /proc and the unit's cgroup.
#
#   sample.sh <watcher-unit> <out.csv>
#
# A watcher that restarts part-way starts the DURATION again in a new file, and
# the readings so far are kept beside it as <out.csv>.before-<time>.
#
# Process columns are the watcher process alone, in KiB. Cgroup columns are
# bytes, and take in the commands the watcher runs and the page cache charged
# to it.
set -euo pipefail

unit=$1
out=$2
interval=${INTERVAL:-300}
duration=${DURATION:-86400}

of_unit() { systemctl --user show "$unit" -p "$1" --value; }
field() { awk -v k="$1:" '$1 == k { print $2 }' "/proc/$pid/status"; }

watched=
while :; do
  now=$(date +%s)
  pid=$(of_unit MainPID)
  if [[ $pid != 0 ]]; then
    if [[ $pid != "$watched" ]]; then
      [[ -z $watched ]] || mv "$out" "$out.before-$(date -u +%Y%m%dT%H%M%SZ)"
      watched=$pid
      start=$now
      echo 'utc,pid,version,uptime_s,rss_kib,anon_kib,swap_kib,peak_rss_kib,cgroup_bytes,cgroup_peak_bytes,cpu_s' > "$out"
    fi
    printf '%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s\n' \
      "$(date -u +%FT%TZ)" "$pid" \
      "$("/proc/$pid/exe" --version | awk '{ print $2 }')" \
      "$(ps -o etimes= -p "$pid" | tr -d ' ')" \
      "$(field VmRSS)" "$(field RssAnon)" "$(field VmSwap)" "$(field VmHWM)" \
      "$(of_unit MemoryCurrent)" "$(of_unit MemoryPeak)" \
      "$(ps -o times= -p "$pid" | tr -d ' ')" >> "$out"
    ((now - start >= duration)) && break
  fi
  sleep "$interval"
done
