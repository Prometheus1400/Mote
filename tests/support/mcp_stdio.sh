#!/bin/sh
record=$1
mode=$2
[ -n "$3" ] && printf %s $$ > "$3"
if [ "$mode" = silent ]; then
    cat > /dev/null
    exit 0
fi
while IFS= read -r line; do
    case $line in
        *notifications/initialized*) continue ;;
    esac
    head=$(printf %s "$line" | sed 's/"arguments".*//')
    mid=$(printf %s "$head" | sed -n 's/.*"id"\s*:\s*\([0-9][0-9]*\).*/\1/p')
    [ -n "$mid" ] || continue
    case $line in
        *initialize*)
            if [ "$mode" = exit-on-init ]; then exit 1; fi
            if [ "$mode" = garbage ]; then printf 'not json at all\n'; exit 0; fi
            version=$(printf %s "$line" | sed -n 's/.*"protocolVersion"\s*:\s*"\([^"]*\)".*/\1/p')
            [ -n "$version" ] || version="2025-11-25"
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"sh-fake","version":"0.1.0"}}}\n' "$mid" "$version"
            ;;
        *ping*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$mid"
            ;;
        *tools/list*)
            if [ "$mode" = hang-list ]; then continue; fi
            if [ "$mode" = gated ]; then
                while [ ! -f "$record.go" ]; do sleep 0.02; done
            fi
            schema='{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}'
            if [ "$mode" = bad-schema ]; then schema='{"type":"nonsense"}'; fi
            printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"get_issue","description":"Look up an issue by number.","inputSchema":%s}]}}\n' "$mid" "$schema"
            ;;
        *tools/call*)
            printf '%s\n' "$line" >> "$record"
            if [ "$mode" = crash-once ] && [ ! -f "$record.crashed" ]; then
                : > "$record.crashed"
                exit 1
            fi
            argid=$(printf %s "$line" | sed -n 's/.*"arguments"[^}]*"id"\s*:\s*\([0-9][0-9]*\).*/\1/p')
            [ -n "$argid" ] || argid=0
            printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"issue %s"}],"isError":false}}\n' "$mid" "$argid"
            ;;
        *)
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$mid"
            ;;
    esac
done
