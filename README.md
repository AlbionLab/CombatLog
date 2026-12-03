# CombatLog

Terminal tool that records Albion Online combat and party traffic to a file, for later analysis.

It is not a damage meter. It captures the game's packets, works out who is who (your character, players, mobs, party members) and writes every hit and heal with its source and target. The output is meant to be studied: compare it with what the game shows, look for event fields nobody decodes yet, test ideas for the meter.

It only reads traffic. It never sends anything to the game or changes it.

## Download

Linux and Windows builds are on the [releases](https://github.com/AlbionLab/CombatLog/releases) page.

## Usage

```
combatlog                    capture until Ctrl+C
combatlog --pcap FILE        read a pcap file instead of capturing live
combatlog devices            list capture devices

--device NAME   capture device (default: every interface)
--out DIR       where logs go (default: ./logs)
--all           log every decoded message, not only combat and party ones
--quiet         no periodic summary in the terminal
```

Capturing needs raw socket access:

- **Linux:** run with `sudo`, or allow the binary once with `sudo setcap cap_net_raw,cap_net_admin+eip ./combatlog`.
- **Windows:** it asks for administrator rights and adds an inbound firewall rule named `CombatLog (packet capture)`.

Each run writes `logs/combatlog-YYYYMMDD-HHMMSS.jsonl` (UTC). The terminal shows zone joins, party changes and, every 10 seconds, damage and healing per player with their main target.

## Output

[JSON Lines](https://jsonlines.org): one JSON object per line, in the order things happened. `t` is the packet time in microseconds since the Unix epoch. Load it with `jq`, pandas (`pd.read_json(path, lines=True)`), DuckDB, or anything else.

| `type` | What it is |
| --- | --- |
| `session` | start of the run: version and device (or pcap file) |
| `packet` | a decoded game message: `dir` (`in`/`out`), `kind` (`event`, `request`, `response`), `code` and all its `params` |
| `join` | you entered a zone: your object id, character id, name, guild, map |
| `entity` | a player or mob appeared: object id, name, character id, guild, mob type |
| `party` | the party changed (`list`, `joined`, `left`, `disbanded`) with the current members |
| `hit` | one health change: `effect` (`damage`/`heal`), `value`, `spell`, and the `source` and `target` entities, each flagged `party: true` when it belongs to your party |
| `end` | the capture was stopped |

A `hit` looks like this:

```json
{"t":1796298823865611,"type":"hit","effect":"damage","value":900.0,"delta":-900.0,"spell":3338,
 "source":{"id":10,"kind":"player","name":"Alpha","guid":"…","mob":null,"party":true},
 "target":{"id":30,"kind":"mob","name":"mob 812","guid":null,"mob":812,"party":false}}
```

By default `packet` lines cover combat, entity and party messages (health updates, casts, new characters and mobs, equipment, kills, party events, zone joins). `--all` writes every message the game sends and receives, which is a lot larger.

Object ids are only valid inside one zone; they are reset on each `join`. Byte arrays of 16 bytes are written as `{"guid": "…"}`, other byte arrays as `{"hex": "…"}`.

## Build

```
cargo build --release
```

Packet capture and decoding come from the [Albion Meter](https://github.com/AlbionLab/AlbionMeter) crates (`meter-capture`, `meter-core`), pinned to a commit in `Cargo.toml`.
