# r/selfhosted draft (for mod review — no launch tone)

Title: I wrote a self-hosted DDoS filter because I kept locking myself out of my own server

---

I run a few services off a single box at home and, like a lot of people here,
I've both been flooded and been the idiot who rate-limited himself. I wanted
something that sits in front of the services, decides fast, and doesn't need
a subscription or a cloud dashboard. Nothing I tried fit, so I spent the
last months writing it: RamShield, a single-node Linux filter in Rust.

Honest list of what broke on my own box first, because that's the useful part:

- The first kernel-path version could hard-lock the NIC on a bad attach. I
  added a userspace safe mode that needs no kernel setup at all, and that is
  now the default install path.
- An early version forgot its blocklist on restart, which meant a crashed
  daemon re-learned the same attacker from scratch — and an audit log that
  couldn't prove what it blocked. Blocks now go through a write-ahead log.
- My own benchmark writeup overstated what one test run proved. Rather than
  trim the README by hand, I made CI fail if the README makes a claim the
  evidence doesn't back. That gate is now the feature I'm most confident in.

What it is: XDP filtering with a userspace fallback, detection from traffic
behavior (no threat-intel feeds, no phone-home), air-gapped by default, MIT
licensed, releases signed with Sigstore. What it is not: a WAF, a cloud
service, or multi-host — the sync path between nodes is the part I trust
least and it's tracked openly in the issue tracker. One box in, one box
protected.

Install is one command in safe mode:

https://github.com/grep999/ramshield

There's a docs/NOT_FOR.md that lists who shouldn't use this. If you're the
kind of person who reads that page first, I'd genuinely like your critique.
