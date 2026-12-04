#!/usr/bin/env bash
# Records the machine facts and the label for the numbers. Run it on an idle machine,
# right before bench.php (the first vmstat row, the average since boot, is skipped). Writes machine.txt; the last line is the label:
#   "measured, loaded machine" when the mean steal is above 1% or the idle load is above 0.5,
#   "measured, quiet machine" otherwise.
set -u
out=${1:-machine.txt}
vm=$(vmstat 1 30)
steal=$(echo "$vm" | awk 'NR == 2 { for (i = 1; i <= NF; i++) if ($i == "st") c = i } NR > 3 { s += $c; n++ } END { printf "%.2f", s / n }')
load=$(cut -d' ' -f1 /proc/loadavg)
label=$(awk -v s="$steal" -v l="$load" 'BEGIN { print (s > 1 || l > 0.5) ? "measured, loaded machine" : "measured, quiet machine" }')
{
  echo "nproc: $(nproc)"
  echo "cpu: $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //')"
  echo "php: $(php -r 'echo PHP_VERSION;')"
  echo "postgresql: $(PGPASSWORD=${PGPASSWORD:-poc} psql -U "${PGUSER:-poc}" -h localhost -d "${PGDATABASE:-monorm_php_poc}" -Atc 'show server_version')"
  echo "uptime: $(uptime)"
  echo "vmstat 1 30:"
  echo "$vm"
  echo "mean steal %: $steal"
  echo "idle load (1 min, after vmstat): $load"
  echo "label: $label"
} | tee "$out"
