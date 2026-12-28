# RamShield Minecraft Availability Campaign
**Prepared:** 2026-12-28  
**Campaign branch:** `campaign/minecraft-availability-2026-12`  
**Product baseline checked:** `master`, release `v0.7.2`  
**Primary audience:** Minecraft server operators and Minecraft-focused hosting providers / server stores  
**Campaign objective:** secure qualified technical conversations and a small number of supervised host-qualification pilots.

## 1. Campaign thesis

Minecraft communities are built around continuity: players expect the server to be there when they return. As abusive traffic and attack workflows become easier to automate, operators need to understand what happens at the network edge of the machine that actually hosts their world.

**Core line:**  
> Your Minecraft world is only as available as the machine behind it.

**Supporting line:**  
> RamShield gives Linux operators local L3/L4 traffic observation, behavioral detection and host-side enforcement they can inspect and verify.

Do not claim that AI itself is the cause of a measured rise in Minecraft attacks. Use “as attack tooling becomes easier to automate” as a forward-looking framing, not a quantified trend claim.

## 2. Audience segments and fit

### A. Independent and community server owners
- Public Java / Bedrock communities, modded networks, survival servers, minigame networks and event servers.
- Best initial fit: operator controls a Linux dedicated/bare-metal host and can qualify its NIC, kernel and network path.
- Pain: availability during abusive ingress, limited visibility into what reaches the host, operational dependence on manual reaction.
- CTA: request a host-fit review and a supervised technical evaluation.

### B. Minecraft hosting providers and server stores
- Providers selling Minecraft instances, dedicated game servers, managed nodes or related infrastructure services.
- Best initial fit: provider has access to host-level Linux telemetry and can test a dedicated node or supported bare-metal environment.
- Potential commercial paths to validate: internal node protection, a paid managed add-on, or a co-designed pilot. These are hypotheses, not existing RamShield integrations or offers.
- CTA: discuss a provider pilot on one qualified node.

### C. Deprioritize initially
- Pure plugin/mod shops, server-list directories and stores with no control over hosting infrastructure.
- Resellers whose customers cannot access the underlying host.
- Providers expecting turnkey anycast scrubbing, global mitigation, Minecraft-protocol bot filtering or guaranteed protection against link saturation.

## 3. Product truth and claim guardrails

Verified from the repository documentation at campaign preparation:

- RamShield is self-hosted, single-node Linux L3/L4 ingress defense.
- Local telemetry feeds userspace behavioral detection; XDP/eBPF is the kernel enforcement boundary when enabled and qualified.
- The system supports TCP/UDP/ICMP flood-oriented detection, TTL-bounded IP/network blocks, local WAL/checkpoint recovery, CLI, dashboard and Prometheus metrics.
- It does not require an external reputation feed or cloud account for its local decision path.
- Current public release is v0.7.2.

**Mandatory limitations in technical and sales conversations:**

1. RamShield is not a cloud scrubbing service, anycast network, WAF or Minecraft-protocol bot-management product.
2. It cannot stop an attack that saturates the ISP uplink before traffic reaches the host.
3. It does not claim to filter Minecraft login/handshake abuse at Layer 7.
4. The optional eBGP RTBH/FlowSpec speaker has no real-peer interoperability evidence and is not part of the one-host protection claim.
5. The repository's XDP compatibility matrix currently has no verified hosting providers. Every target host must be qualified. In particular, many virtio-based VPS interfaces cannot attach native `drv` XDP; `skb` mode is a different, lower-performance path and must not be presented as equivalent.
6. No public benchmark or customer outcome is approved for campaign use. The README explicitly withholds performance numbers pending reproducible evidence.

**Safe claims:**
- “Host-side Linux L3/L4 ingress defense.”
- “Local traffic observation and behavioral detection.”
- “TTL-bounded enforcement in the kernel when XDP is enabled and the host qualifies.”
- “Operator-visible status, metrics and recovery state.”
- “Designed for operators who want to inspect and verify their own defense path.”

**Do not say:**
- “AI-powered DDoS protection.”
- “Stops all DDoS attacks” / “keeps every Minecraft server online.”
- “Zero latency,” “100% mitigation,” “unlimited attack capacity,” or any unverified throughput.
- “Minecraft bot protection” without a strict L3/L4 qualification.
- “Works on every VPS/provider/NIC.”
- “Upstream scrubbing included” or “automatic ISP mitigation.”

## 4. Landing-page copy

### Hero
**Keep the machine behind your Minecraft server ready for the next attack.**

RamShield is self-hosted Linux ingress defense for operators who want local traffic visibility and host-side enforcement they can inspect. Observe abusive TCP, UDP and ICMP patterns, make bounded decisions, and enforce at the kernel boundary on qualified hosts.

**Primary CTA:** Check whether your Linux host is a fit  
**Secondary CTA:** Read the technical boundaries

### Problem
A Minecraft server is more than a game process. It depends on the network interface, kernel, host resources and upstream connection beneath it. Automated attack tooling makes it sensible to prepare and test that edge before a busy weekend or a major event.

### What RamShield does
- Observes local ingress telemetry.
- Detects traffic patterns associated with abusive TCP, UDP and ICMP activity.
- Applies explicit, expiring IP/network decisions.
- Projects enforcement into XDP/eBPF when the host and interface qualify.
- Keeps local decision and recovery state inspectable through its WAL, dashboard, CLI and metrics.

### Honest boundary
RamShield protects the host it runs on. It is not upstream scrubbing and cannot recover an already-saturated internet link. It is not a Minecraft-protocol firewall or WAF. Host compatibility is not assumed: we qualify the actual kernel, driver and interface before enabling XDP enforcement.

### CTA
**Run a host-fit review.** Share your Linux distribution, kernel, network driver and hosting environment. We will determine whether a safe userspace evaluation or a qualified XDP test is appropriate.

## 5. Audience-specific campaign copy

### Post A — server owner / community operator
**Your players see a Minecraft server. You operate the machine underneath it.**

When traffic gets abusive, the game process is only one part of the problem. The host's network path and kernel matter too.

RamShield is self-hosted Linux L3/L4 ingress defense: local traffic observation, behavioral detection and expiring host-side enforcement, with XDP/eBPF available only where the actual host qualifies.

It is not a magic shield, a Minecraft plugin or upstream scrubbing. It is a network defense layer you can inspect and test on your own infrastructure.

Running a serious Java or Bedrock community on Linux dedicated hardware? We are looking for a small number of operators to qualify real hosts and share the results.

Project and technical boundaries: https://github.com/grep999/ramshield

### Post B — hosting provider / server store
**A Minecraft hosting plan is a promise of availability. What happens at the node?**

RamShield is a self-hosted Linux L3/L4 ingress-defense project for operators who want local detection and host-side enforcement they can inspect.

We are opening technical conversations with Minecraft hosting providers about a one-node qualification pilot: verify the kernel, NIC/driver, deployment mode and operational fit before discussing any customer-facing offer.

No claim of universal VPS compatibility, no upstream scrubbing promise, and no made-up mitigation benchmark.

If you operate Minecraft nodes and can provide a test environment, let's compare notes: https://github.com/grep999/ramshield

### Post C — AI-threat-era framing
**The next attack does not need to be clever if it is cheap to repeat.**

As more operational tooling becomes automated, server operators should not rely on manual reaction alone. They should know what their host observes, what it decides, where enforcement happens and what happens when the process restarts.

RamShield focuses on that host-side layer: local telemetry, behavioral detection, expiring decisions, XDP/eBPF enforcement on qualified Linux hosts, and durable local state.

It does not replace upstream capacity or application-layer Minecraft protection. It gives operators a testable L3/L4 defense component.

https://github.com/grep999/ramshield

## 6. Direct outreach drafts

### To a server owner
Subject: A host-level security pilot for your Minecraft server

Hi,

I saw that you operate a Minecraft server/community and wanted to ask about the Linux host behind it.

I'm working on RamShield, a self-hosted Linux L3/L4 ingress-defense project. It observes local traffic patterns, detects abusive TCP/UDP/ICMP activity and can enforce expiring decisions through XDP/eBPF when the host and NIC qualify.

It is not upstream DDoS scrubbing or Minecraft-protocol bot filtering, so I would rather qualify the actual environment than promise something broad.

Would you be open to a short technical review of the host/kernel/network driver and, if it fits, a supervised one-host evaluation?

Project: https://github.com/grep999/ramshield

### To a hosting provider / store
Subject: One-node qualification pilot for Minecraft hosting infrastructure

Hi,

I'm reaching out because you provide Minecraft server hosting / infrastructure.

RamShield is a self-hosted Linux L3/L4 ingress-defense project built around local telemetry, behavioral detection, TTL-bounded enforcement and an XDP/eBPF path where the host qualifies.

I'd like to explore a narrowly scoped provider pilot: one node, documented kernel and NIC qualification, a controlled evaluation, and an honest report of what works and what does not. This is not a claim that every VPS can use native XDP or that RamShield replaces upstream scrubbing.

Is there someone on your infrastructure or security team who would be open to reviewing the technical fit?

Project: https://github.com/grep999/ramshield

## 7. Short video / demo script (30 seconds)

**0–5s — Hook**  
Visual: Minecraft server list / player connection screen, then cut to a Linux host terminal.  
Voice: “Players see the world. You have to protect the machine underneath it.”

**5–12s — Problem**  
Visual: simple ingress-to-host diagram.  
Voice: “Abusive traffic can pressure the host before your game process gets a chance to respond.”

**12–22s — Product**  
Visual: actual RamShield dashboard/CLI, only from a reproducible current build.  
Voice: “RamShield observes local traffic, detects suspicious network patterns and can apply expiring host-side blocks through XDP on qualified Linux systems.”

**22–27s — Boundary**  
Visual: one-host diagram with upstream link shown separately.  
Voice: “It is not upstream scrubbing or Minecraft-protocol filtering. We qualify the real host first.”

**27–30s — CTA**  
Visual: repository URL.  
Voice: “Run a host-fit review. Help us test the edge beneath your server.”

Do not fabricate an attack animation or imply the shown dashboard is a live customer deployment. Label simulations clearly.

## 8. Channel plan

1. **r/admincraft** — participate only where self-promotion is permitted; answer infrastructure questions first, disclose affiliation, link to the host-fit review only when relevant. The community's host directory is a useful map of providers, not permission to advertise.
2. **Minecraft server-owner Discords** — start with the Owners Alliance and public owner communities. Read rules, ask moderators before promotional posts, and avoid unsolicited DMs.
3. **Hosting-provider partnerships** — approach infrastructure/security contacts through published business channels. Lead with the one-node qualification pilot, not a reseller pitch.
4. **GitHub** — publish the campaign's technical boundaries, reproducible demo and deployment evidence; invite issue/discussion feedback.
5. **Server owner communities and hosting directories** — use for listening and identifying operators, not mass posting.

Candidate public discovery points:
- Owners Alliance: https://discord.com/servers/owners-alliance-1391050269898444820
- r/admincraft host directory: https://www.reddit.com/r/admincraft/wiki/hosts/
- Minecraft server-owner Discord directory: https://communityone.io/minecraft-server-modifier-server-owner-discord-servers/
- Minecraft hosting Discord directory: https://top.gg/discord/servers/tag/minecraft-hosting

All community participation must follow each community's current rules. No automated posting, scraping behind login, unsolicited bulk DMs or repeated cross-posting.

## 9. Pilot design

**Pilot offer:** one host, one operator, documented qualification, controlled observation, and a written findings report.

Before any enforcement:
- Record distro, kernel, NIC driver, interface, hosting provider and network topology.
- Establish whether the host is dedicated/bare metal or virtualized.
- Run read-only diagnostics and userspace mode first.
- Qualify XDP attach/detach and enforcement semantics on a disposable/test host.
- Keep a rollback path and confirm management access out-of-band.
- Never run disruptive traffic tests against production or third-party infrastructure.
- Record false positives, missed cases, CPU/memory, drops, recovery behavior and operator experience. Do not publish results without permission and reproducible evidence.

**Pilot success criteria:**
- Host and driver qualification is documented.
- Operator can explain what RamShield sees and does not see.
- Detection decisions are inspectable.
- Enforcement state and expiry are observable.
- Recovery after restart is verified.
- Limitations and failure cases are written down.
- Operator agrees to a public reference only if they independently choose to provide one.

## 10. Two-week execution plan

### Days 1–2: readiness
- Confirm landing page and public contact route.
- Build a reproducible, clearly labeled demo on a safe test host.
- Prepare host-fit checklist and pilot report template.
- Review every campaign claim against `docs/BOUNDARIES.md` and `docs/XDP_COMPATIBILITY.md`.

### Days 3–5: community discovery
- Map 20 qualified server operators and hosting providers.
- Review each community's promotion rules.
- Participate in 2–3 relevant technical discussions with useful, non-promotional answers.
- Ask moderators before posting a campaign announcement.

### Days 6–9: conversations
- Send individually researched outreach only through public business contact routes.
- Target 10 high-fit operators/providers, not a bulk blast.
- Ask for environment details; do not ask for credentials or production access.
- Schedule host-fit reviews.

### Days 10–14: pilot conversion
- Select up to 3 technically suitable pilot candidates.
- Run qualification on controlled environments.
- Publish only reproducible technical notes and approved operator feedback.
- Review conversion, objections and product gaps before expanding.

## 11. Measurement

Primary measures:
- Qualified operators/providers identified.
- Replies from infrastructure decision-makers.
- Host-fit reviews completed.
- Hosts that pass qualification.
- Supervised pilots started and completed.
- Reproducible findings and approved references.

Secondary measures:
- GitHub repository visits, stars, issues and discussions attributable to campaign links.
- Community post engagement, only where posting is permitted.

Do not optimize for impressions or raw Discord member counts.

## 12. Immediate blockers before broad promotion

- **Host compatibility evidence:** `docs/XDP_COMPATIBILITY.md` currently lists no verified providers. Obtain at least one external host qualification before implying provider compatibility.
- **VPS positioning:** native `drv` XDP may fail on common virtual NICs. The campaign must not imply that ordinary VPS plans will receive the full kernel path.
- **Demo evidence:** use the current dashboard/CLI with a labeled local test; do not present simulation counters as benchmark results or customer outcomes.
- **Website conversion:** make sure the landing page explains boundaries and offers a simple host-fit contact route.
- **Lead research:** build and verify a prospect list before outreach; do not infer emails or send bulk messages.

## 13. Source of truth

Repository documentation checked on 2026-12-28:
- README: https://github.com/grep999/ramshield/blob/master/README.md
- Boundaries: https://github.com/grep999/ramshield/blob/master/docs/BOUNDARIES.md
- XDP compatibility: https://github.com/grep999/ramshield/blob/master/docs/XDP_COMPATIBILITY.md
- Quickstart: https://github.com/grep999/ramshield/blob/master/docs/QUICKSTART.md
- Latest release: https://github.com/grep999/ramshield/releases/tag/v0.7.2

External audience discovery:
- r/admincraft host directory: https://www.reddit.com/r/admincraft/wiki/hosts/
- Owners Alliance: https://discord.com/servers/owners-alliance-1391050269898444820
- Public owner Discord directory: https://communityone.io/minecraft-server-modifier-server-owner-discord-servers/
- Minecraft hosting Discord directory: https://top.gg/discord/servers/tag/minecraft-hosting
