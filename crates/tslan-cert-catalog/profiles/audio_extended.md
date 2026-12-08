<!-- From audio_extended.md in tslan-org/profiles: its title, version and Conformance section. -->

# Extended Audio Profile

Version: 1.1-draft

## 3. Conformance

| ID | Requirement | Reference |
|----|-------------|-----------|
| | **Talker and listener** | |
| EA-01 | Meets every requirement of the Basic Audio Profile, apart from its exemption from SR Class A | §2 |
| EA-02 | Supports AAF with 24-bit samples packed in 32-bit integers, at 96 kHz and at 192 kHz | §1 |
| EA-03 | Supports both SR Class A and SR Class B at every sample rate, with the samples per frame of the table | §2 |
| EA-04 | Supports, at each sample rate and in each SR class, the 2-channel stream, and the 8-channel stream where its frames fit in one Ethernet frame | §2 |
