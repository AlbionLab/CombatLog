# CombatLog

Terminal tools to record Albion Online combat and party traffic and study it later.

It is not a damage meter. `combatlog` captures the game's packets, works out who is who (your character, players, mobs, party members) and writes every message Albion Meter reads, plus every hit and heal with its source and target. `combatread` opens the file and walks through the fight line by line.

The output is meant for analysis: compare it with what the game shows, look for event fields nobody decodes yet, test ideas for the meter. It only reads traffic. It never sends anything to the game or changes it.

## Download

Linux and Windows builds are on the [releases](https://github.com/AlbionLab/CombatLog/releases) page. Each archive has both programs.

## Recording

```
combatlog                    capture until Ctrl+C
combatlog --pcap FILE        read a pcap file instead of capturing live
combatlog devices            list capture devices

--device NAME   capture device (default: every interface)
--out DIR       where logs go (default: ./logs)
--all           record every decoded message, not only the ones Albion Meter reads
--quiet         no periodic summary in the terminal
```

Capturing needs raw socket access:

- **Linux:** run with `sudo`, or allow the binary once with `sudo setcap cap_net_raw,cap_net_admin+eip ./combatlog`.
- **Windows:** it asks for administrator rights and adds an inbound firewall rule named `CombatLog (packet capture)`.

Each run writes `logs/combatlog-YYYYMMDD-HHMMSS.msgpack.zst` (UTC). While it runs, the terminal shows zone changes, party changes and, every 10 seconds, damage and healing per player with their main target.

## Reading

```
combatread FILE              browse the fight line by line
combatread FILE --text       every record as a readable line
combatread FILE --json       every record as JSON Lines (for jq, pandas, DuckDB)
combatread FILE --summary    damage, dps, healing and damage taken per player
```

The browser shows the timeline on the left and, on the right, the totals of every player up to the selected line, so moving the cursor replays the fight.

| Key | |
| --- | --- |
| `↑` `↓` `PgUp` `PgDn` `Home` `End` | move |
| `1` `2` `3` | combat only, all events, everything including raw packets |
| `p` | only hits where a party member is the source or the target |
| `/` | filter by text (names, mob ids, packet codes) |
| `Enter` | full record |
| `q` | quit |

Party members are cyan, other players white, mobs yellow.

## File format

A zstd stream of MessagePack maps, one per record, in the order things happened. Records are flushed every second, so a capture that was killed is still readable up to that point.

Every record has `type` and `t` (packet time, microseconds since the Unix epoch):

| `type` | Fields |
| --- | --- |
| `session` | `version`, `source` (device or pcap file) |
| `packet` | `dir` (`in`/`out`), `kind` (`event`/`request`/`response`), `code`, `result`, `params` (all parameters by key) |
| `join` | you entered a zone: `object`, `guid`, `name`, `guild`, `alliance`, `map` |
| `leave` | you are changing zone: `destination` |
| `entity` | a player or mob appeared: `actor`, `guild`, `alliance` |
| `party` | `event` (`list`, `joined`, `left`, `disbanded`) and the current `members` |
| `hit` | `effect` (`damage`/`heal`), `value`, `spell`, `source`, `target` |
| `end` | the capture was stopped |

An actor is `{id, kind, name, guid, mob, party}`: `kind` is `player`, `mob` or `unknown`, `mob` is the mob type, `party` says whether it belongs to your party. Object ids only hold inside one zone and are reset on each `join`. In `params`, 16-byte arrays are written as `{"guid": "…"}` and other byte arrays as `{"hex": "…"}`.

`packet` records cover what Albion Meter reads:

- events: health updates (6, 7), casts (18), items (26, 30), new players and mobs (29, 123), loot (44), chat (74), equipment (90), kills (165), party (228–244, 670)
- responses: zone join (2), zone change (41), container contents (143), leave (237)
- requests you send: casts (24), item moves (30), party actions (225, 227), leave (237)

`--all` records every message the game sends and receives.

Reading it from Python:

```python
import msgpack, zstandard

with open("combatlog-20261203-120000.msgpack.zst", "rb") as f:
    stream = zstandard.ZstdDecompressor().stream_reader(f)
    for record in msgpack.Unpacker(stream, raw=False):
        if record["type"] == "hit":
            print(record["source"]["name"], record["value"], record["target"]["name"])
```

Or convert it once with `combatread FILE --json > fight.jsonl`.

## Build

```
cargo build --release
```

Packet capture and decoding come from the [Albion Meter](https://github.com/AlbionLab/AlbionMeter) crates (`meter-capture`, `meter-core`), pinned to a commit in `Cargo.toml`.
