# ADR 0005: No conversion to WebP, AVIF or JPEG XL

## Status

Accepted

## Date

Recorded 2026-12-01; decided earlier, exact date not recorded.

## Context

WebP, AVIF and JPEG XL would make many pictures much smaller than any PNG or JPEG optimizer
can. The library's pictures are shared through messaging apps and services (Discord and
WhatsApp among them) that do not accept all of these formats, and replacing a file's format
changes how every program that opens it behaves.

## Decision

Pictures keep their format. The only picture conversions are lossless BMP and TGA to PNG,
which every program reads. Animated GIFs over a size threshold become video, which messaging
apps accept.

## Consequences

- Savings on pictures are limited to what PNG and JPEG optimizers reach.
- Every processed picture opens wherever it opened before.

## Alternatives considered

- **Optional WebP or AVIF conversion.** Rejected by the owner for compatibility; can be
  revisited with a new record.
