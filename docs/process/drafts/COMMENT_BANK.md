# 12-answer comment bank — Show HN day

Rules: first person, no numbers, every answer ends in a doc link, no digs,
admit scope before defending.

1. **"Why not just use nginx rate limiting / fail2ban?"**
   Different layer and different failure mode: fail2ban reacts after logs
   exist, RamShield drops at XDP before the packet reaches the stack, and
   decisions are WAL-durable so a crash doesn't forget. Where nginx is the
   right tool I say so in the comparisons doc. → docs/ENGINE_COMPARISON.md

2. **"Your numbers are unverifiable."**
   Correct, and that's the point of the gate: the repo refuses to publish
   numbers it can't back with raw data and repeated sessions. The benchmark
   page is archived and marked do-not-cite. → docs/BOUNDARIES.md,
   docs/REPRODUCE.md

3. **"Single maintainer = supply-chain risk."**
   True. Mitigations in place: Sigstore-signed releases with SBOMs, provenance
   in CI, and the whole thing is small enough to read in an afternoon. If
   that's not enough for your threat model, don't deploy it — that's a
   reasonable conclusion. → docs/BOUNDARIES.md

4. **"XDP requires root/kernel access?"**
   Safe mode is pure userspace with systemd integration — no kernel setup.
   XDP mode is opt-in and the compatibility caveats are documented. →
   docs/XDP_COMPATIBILITY.md

5. **"The mesh part looks sketchy."**
   It is the weakest component and the issues (#99, #100, #101) are open on
   purpose. Single host is the supported deployment; mesh is documented as
   not production-ready. → docs/BOUNDARIES.md

6. **"How does detection work without threat feeds?"**
   Traffic features only: rate trajectory, protocol behavior, subnet
   reputation learned locally. No feeds means nothing to subpoena, buy, or
   stale out, and no phone-home. → docs/DEFENSE_MODEL.md

7. **"Why Rust?"**
   The parser is the trust boundary; I wanted a language where a mistake in
   packet-boundary arithmetic is a compile error, not a CVE class. That and
   single-binary deploys with no runtime. → docs/ARCHITECTURE.md

8. **"What happens when it crashes?"**
   Blocks are written through a WAL before taking effect, so recovery
   re-arms the same decisions. There's a doctor command that reports state
   health instead of failing silently. → docs/DOCTOR.md

9. **"Is this tested against real attacks?"**
   Against simulated attack profiles and a documented protocol suite; the
   boundaries doc is explicit that field variance is high and independent
   verification doesn't exist yet. I'd rather say that than imply a lab run
   is a war story. → docs/REPRODUCE.md

10. **"Why not cloudflare?"**
   Different product class — they scrub at the edge, this is on-prem and
   sovereign. The comparison table says so rather than pretending we compete.
   → docs/ENGINE_COMPARISON.md

11. **"License / can I use it commercially?"**
   MIT, trademark policy separate. → LICENSE, TRADEMARK.md

12. **"What's next?"**
   The honest order: fix the mesh issues or remove the feature, publish raw
   benchmark data with repeated sessions so the numbers can leave the
   archive, then harden the install path based on the clean-VM tests. The
   roadmap is public. → BACKLOG.md (repo root)
