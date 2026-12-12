# ADR 0004: Pictures default to SSIMULACRA2 93, with 85 and 80 as options

## Status

Accepted

## Date

2026-11-19

## Context

Lossy picture candidates are accepted only above a SSIMULACRA2 score against the original. The
floor of 93 was chosen as visually lossless and assumed to match pingo's `-quality=100`. A
comparison with Pinga on 5 large PNGs showed otherwise: Pinga's lossy output scored 81 to 83
at about 25% of the original size, and pingo `-quality=100` scored 86 to 89.

## Decision

The **Images** setting offers three floors: 93 (default, visually lossless), 85 and 80 (about
Pinga's level, slight banding up close). Cover art and comic pages follow the chosen floor;
PDF pictures stay at 93. The history records the floor each file was done at: a pass at a
floor covers later requests at that floor or higher, so lowering the floor redoes pictures
once. At 85 and 80, JPEGs saved below quality 90 are also searched, from quality 50.

## Consequences

- The default keeps its visually lossless meaning; users who accept Pinga's trade-off can
  choose it explicitly.
- Lowering the floor triggers one more pass over pictures and audio with cover art.

## Alternatives considered

- **Lower the default to Pinga's level.** Rejected: slight banding is visible up close.
