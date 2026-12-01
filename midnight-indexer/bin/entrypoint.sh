#!/bin/bash

trap 'rm /var/run/midnight-indexer/running' EXIT
trap 'kill -SIGINT $PID' INT
trap 'kill -SIGTERM $PID' TERM

touch /var/run/midnight-indexer/running
midnight-indexer &
PID=$!
# A trapped signal interrupts `wait` while the indexer still runs, so wait again until it has
# exited, then pass its exit status on.
wait $PID
status=$?
while kill -0 $PID 2>/dev/null; do
    wait $PID
    status=$?
done
# If the indexer exited between an interrupted `wait` and the check above, `status` is the
# interruption's; this `wait` returns the indexer's own, or 127 if it was already collected.
wait $PID 2>/dev/null
last=$?
if [ $last -ne 127 ]; then
    status=$last
fi
exit $status
