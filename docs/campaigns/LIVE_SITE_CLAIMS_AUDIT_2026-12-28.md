# Live RamShield Landing Page Claims Audit
**Checked:** 2026-12-28  
**Page:** https://ramshield.alwaysdata.net  
**Current repository baseline:** `master`, release `v0.7.2`  
**Status:** BLOCKS public campaign traffic

## Finding

The live page is not aligned with the current product boundary documentation. Do not direct Minecraft server operators, hosting providers, prospects or paid traffic to it until corrected.

## Specific mismatches observed

| Live page statement / behavior | Current repository evidence | Required action |
|---|---|---|
| “Stop Terabit Floods at the NIC” / broad autonomous DDoS mitigation positioning | `docs/BOUNDARIES.md`: self-hosted, single-node L3/L4 ingress defense; not a cloud scrubbing service | Replace with accurate host-side L3/L4 description |
| 100GbE, 14.88–24+ Mpps/core, sub-microsecond latency and comparative performance figures | README says performance numbers are held until raw data and repeated sessions are published | Remove all such figures and comparisons |
| Automatic BGP FlowSpec / upstream carrier scrubbing | `docs/BOUNDARIES.md`: optional BGP speaker has no real-peer interop evidence; upstream escalation is not part of one-host defense claim | Remove operational/production implication; mention only as experimental/unsupported if essential |
| Broad native XDP compatibility / any standard kernel and NIC | `docs/XDP_COMPATIBILITY.md`: no provider verified; virtio/Xen/Hyper-V netback often lacks native driver hook | Explain qualification; do not imply compatibility before a dated host test |
| Generic “zero latency”, “100% sovereign”, “immune”, “zero data loss” language | No matching measured customer evidence in current public product docs | Remove absolutes and outcome guarantees |
| Installer pinned to `v0.6.0` | Latest public release checked: `v0.7.2` | Use current install route/version only after verifying release assets and instructions |
| No clear operator qualification/contact CTA | Campaign needs a host-fit review path | Add visible form/email/contact route and define what environment details are safe to share |

## Approved replacement hero

**Host-side Linux ingress defense for operators who want to see what reaches their server.**

RamShield observes local TCP, UDP and ICMP traffic patterns, detects abusive behavior and supports expiring host-side enforcement. XDP/eBPF enforcement is available only when the actual kernel, network driver and interface qualify.

**CTA:** Request a host-fit review  
**Secondary link:** Read the technical boundaries

## Required boundary block

RamShield protects the Linux host where it runs. It is not upstream DDoS scrubbing, an anycast network, a WAF or Minecraft-protocol bot management. It cannot stop an attack that saturates the ISP uplink before traffic reaches the host. Native XDP support depends on the host and network driver; qualification is required.

## Acceptance checklist

- [ ] Hero, title, description and social metadata accurately describe single-host Linux L3/L4 ingress defense.
- [ ] Remove unsupported performance numbers, latency claims and third-party comparisons.
- [ ] Remove claims of proven upstream BGP mitigation or automatic carrier scrubbing.
- [ ] Remove universal provider/NIC/kernel compatibility claims.
- [ ] Clearly distinguish native `drv`, generic `skb` and userspace-only operation.
- [ ] Update install command and release reference to current verified `v0.7.2` instructions.
- [ ] Add host-fit CTA and a working public contact route.
- [ ] Explain the limits: no upstream scrubbing, no WAF/Minecraft L7 bot filtering, no protection against already-saturated uplinks.
- [ ] Re-fetch the deployed page and verify body text, page metadata, Open Graph and Twitter cards.
- [ ] Only then replace campaign links with the corrected landing page.

## Source of truth

- [README.md](https://github.com/grep999/ramshield/blob/master/README.md)
- [Boundaries](https://github.com/grep999/ramshield/blob/master/docs/BOUNDARIES.md)
- [XDP compatibility](https://github.com/grep999/ramshield/blob/master/docs/XDP_COMPATIBILITY.md)
- [Quickstart](https://github.com/grep999/ramshield/blob/master/docs/QUICKSTART.md)
- [Release v0.7.2](https://github.com/grep999/ramshield/releases/tag/v0.7.2)

Tracking issue: https://github.com/grep999/ramshield/issues/132  
Campaign draft: https://github.com/grep999/ramshield/pull/131
