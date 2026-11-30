# ADR 0007: Code-signing route

**Status:** Proposed. **No decision.** Choice and legal entity are due at gate **G-SIGN** (by v0.1; W11 raw / W14 buffered). Previews ship unsigned. Facts collected 2026-11-27.

## Options

| | A. SignPath Foundation (OSS) | B. Azure Artifact Signing | C. OV code-signing certificate |
|---|---|---|---|
| Cost | Free for qualifying OSS (per SignPath terms) | Consumption. Basic plan listed at $9.99/mo for 5,000 signatures, $0.005 each beyond (**unverified**, secondary source; check the Azure pricing page) | CA-dependent. 2023 list: DigiCert OV $539/yr + $120 hardware token (**stale**, no 2026 price checked) |
| Who may apply | OSS projects meeting the criteria below | Organizations in listed regions; individuals in US or Canada only | Any entity the CA validates |
| Key storage | Foundation-held | Microsoft-managed | Hardware token or cloud HSM (required, see below) |
| Lead time | Application review (**unverified**) | Identity validation 1-30 business days (per Microsoft) | CA validation (**unverified**) |
| Publisher name on cert | SignPath Foundation | Verified legal entity | Legal entity |

## Facts

### A. SignPath Foundation

Source: [signpath.org/terms](https://signpath.org/terms), accessed 2026-11-27.

- License: OSI-approved, no commercial dual-licensing for all components. Repo: MIT OR Apache-2.0 must be checked against "commercial dual-licensing".
- Project must be actively maintained and **already released** in the form to be signed. Relevant: previews are unsigned, so the first signed artifact comes after a release exists.
- Functionality documented on the download page.
- Signing team must own development and the repo.
- No malware, proprietary code, or hacking tools.
- Policy text on the project home page, containing "Code signing policy".
- Each signature proves a verifiable automated build from the repo. Build scripts and CI configs count as source.
- MFA required for all team members on SignPath and the repo.
- Attribution line required: "Free code signing provided by SignPath.io, certificate by SignPath Foundation".
- Manual approval per release.
- **Unverified:** batch-build handling (page does not address it explicitly).
- Note: the terms page states the code of conduct is still a draft.

### B. Azure Artifact Signing (formerly Trusted Signing)

Source: [Microsoft Learn quickstart](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart), accessed 2026-11-27.

- Public Trust: organizations in the US, Canada, EU, UK, Australia, New Zealand, Japan, South Korea, Singapore, Switzerland, Norway, Israel. **Individuals: US or Canada only.** The geographic restriction does not apply to Private Trust certificates.
- Account regions (Azure): 15 listed on the quickstart page (e.g. East US, West Europe, North Europe).
- Individual validation takes the legal name and address from an Individual-type Azure billing account.
- Identity validation: 1-30 business days; documents may be requested.
- **Unverified:** a Microsoft Q&A thread (March 2026, marked AI-generated) reports individual onboarding limited further during preview, with some non-US/CA countries unable to select a country. Confirm in the Azure portal before relying on it.
- Pricing: confirm on the Azure pricing page (see table above, unverified).

### C. OV code-signing certificate

Sources: [SSL.com: key storage requirements change 2023](https://www.ssl.com/article/code-signing-key-storage-requirements-will-change-on-june-1-2023/amp/), [Entrust: CA/B Forum private key update](https://entrust.com/blog/2022/09/ca-browser-forum-updates-requirements-for-code-signing-certificate-private-keys), [TheSSLStore: price changes](https://www.thesslstore.com/blog/code-signing-price-changes-as-cas-align-with-new-industry-standards/). Accessed 2026-11-27.

- Since 1 June 2023, CA/B Forum rules require code-signing keys in a hardware module (FIPS 140-2 Level 2 or Common Criteria EAL 4+ per secondary sources). Applies to OV and EV public certs, not private PKI.
- Per SSL.com, new code-signing certs ship on FIPS-validated tokens or use the CA's cloud signing service, not as downloadable files.
- Extra fee for the token (2023 figure: $120 DigiCert).
- **Unverified:** validity cap (secondary source cites ballot CSC-31: 460 days from 1 Mar 2026). Not checked against the ballot text.

## Impact on the pipeline

- Planned per red-team finding 12 (adjudication report): hermetic no-secret build job, then a separate signing job. Signing covers own PEs only, with manual approval per release. Route still open (this ADR).
- A hardware token (option C) needs a signing host. Cloud options (A, B) do not, per the source facts above.

## Open items

- Legal entity name and GitHub org owner (plan unresolved question 1).
- Confirm MIT OR Apache-2.0 is acceptable for SignPath's "no commercial dual-licensing" wording.
- Confirm Azure Artifact Signing individual or org eligibility for the team's locations.
- Get current OV and token prices from CAs.

## Related

[ADR 0005](./0005-license-policy-clean-room.md), [roadmap](../../project/roadmap.md), [Phase 12 plan](../../../plans/261127-1912-redesk-windows-client/phase-12-packaging-signing-release.md)
