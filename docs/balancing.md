# Balancing

Balancing decides which machine and which model answers a request, and which request gets memory when two want it.

## Contents

- [Choosing a link](#choosing-a-link).
- [Caller classes](#caller-classes).
- [Memory](#memory).
- [Failover as balancing](#failover-as-balancing).
- [Warm models](#warm-models).

## Choosing a link

A request names a role or a model. A role expands to its chain, and the chain is tried in order. The ledger and the gate decide whether a local member can load, and peers answer for themselves.

A role marked `spread = true` changes the order. Each request goes to the member with the fewest requests in flight, and ties keep chain order. Use it for a role whose members are copies of the same model on different machines.

A request for `model@peer` goes to that peer and nowhere else.

## Caller classes

Every key has a class, and a sender can lower it with the `x-cogitator-class: low` header. A sender cannot raise it above the key's class, except that an interactive key may mark a request interactive.

- **Interactive**: a person waiting. It may evict idle models and may displace busy automated work.
- **Normal**: automated work that matters. It may evict idle models but never a busy one.
- **Low (background)**: work that can wait. It never evicts, and the gate holds it until the keyboard and mouse have been quiet for `idle_secs`.

A sign-in through Cloudflare Access is interactive.

## Memory

Each machine keeps a ledger. Its budget is the smaller of `cap_percent` of `total_mb` and `total_mb` minus `floor_mb`. A total of 16303 MB, a floor of 1536 MB, and a cap of 90% give min(14672, 14767), which is 14672 MB.

A resident engine is always on and counts on the ledger. An elastic engine counts zero because it gives the device back when its own gate says the GPU is busy.

Where the platform reports video memory, the cabinet shows the device figures and the per-process figures next to the ledger, and warns when they drift apart or when a program outside Cogitator is using the card.

On a machine whose sensors read video memory, the memory Cogitator may use shrinks as other programs take it: the budget is device total minus external use minus `vram_headroom_mb`. When loaded engines stay over that budget for `pressure_hold_secs`, Cogitator sheds engines and refuses loads that would go over it, so requests move to the next chain member (see Eviction).

## Failover as balancing

A closed gate or a full ledger moves work to the next chain member. A request that cannot run here runs on another machine instead of waiting, and the response says where it ran. An engine that is draining or shed under memory pressure takes no new requests, and they go to the next chain member the same way a refused load does. A direct model request falls through like this only when the engine has `backups` set, and without them it gets a 503.

## Warm models

A model listed in `[ledger].warm`, or marked `warm = true`, stays loaded while memory is free and comes back by itself once memory returns. Any caller that is not background may evict an idle warm model, whatever the priorities are. A manual unload holds the warm keeper off for 15 minutes.
