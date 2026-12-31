<!-- From audio_extended.md in tslan-org/profiles: its title, version and Conformance section. Copyright (c) 2026 tsLAN, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/ -->

# Extended Audio Profile

Version: 1.0-draft

## 3. Conformance

In the Status column, M is mandatory, R is recommended and O is optional.

| ID | Requirement | Status | Reference |
|----|-------------|--------|-----------|
| | **Talker and listener** | | |
| EA-01 | Meets every requirement of the Basic Audio Profile, apart from its exemption from SR Class A | M | §2 |
| EA-02 | Supports AAF at 96 kHz and at 192 kHz, with 24-bit samples packed in 32-bit integers and with 32-bit samples | M | §1 |
| EA-03 | Supports both SR Class A and SR Class B at every sample rate, with the samples per frame of the table | M | §2 |
| EA-04 | Supports, at each sample rate and in each SR class, the 2-channel stream, and the 8-channel stream where its frames fit in one Ethernet frame | M | §2 |
