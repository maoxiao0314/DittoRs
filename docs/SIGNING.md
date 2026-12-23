# Windows release trust

The [tag workflow](../.github/workflows/release.yml) generates [GitHub build provenance](https://github.com/actions/attest-build-provenance) for the installer, portable ZIP and checksum list after CI passes. Only the provenance job can request an OIDC token and write attestations. Publication waits for that job. Existing releases do not acquire attestations retroactively.

From a directory containing the three downloaded assets for one release, verify each file with the GitHub CLI:

```powershell
Get-ChildItem -File -Path *.msi, *.zip, SHA256SUMS.txt | ForEach-Object {
    gh attestation verify $_.FullName --repo maoxiao0314/DittoRs --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml
    if ($LASTEXITCODE) { throw "Verification failed for $($_.Name)" }
}
```

Check the workflow and tag in the result against the release you intended to download. Windows Authenticode signing is currently disabled. GitHub provenance alone does not give the files a Windows publisher identity.

## Code signing policy

**Application under review.** DittoRs releases are currently unsigned. The following credit applies once the SignPath Foundation approves the application.

> Free code signing provided by SignPath.io, certificate by SignPath Foundation.

Only Windows MSI installers and executable files built by GitHub Actions from official release tags in [this repository](https://github.com/maoxiao0314/DittoRs) will be eligible for signing.

**Committers, Reviewers, and Approvers** · [@maoxiao0314](https://github.com/maoxiao0314) (project owner)

The owner uses multi-factor authentication (MFA) on both GitHub and SignPath. A maintainer must review every external pull request before merging it. The approver must manually approve each signing request.

[Privacy policy](../PRIVACY.md) · [SignPath Foundation terms](https://signpath.org/terms)

## Enabling SignPath in a future release

1. Obtain an approved signing project and certificate. Configure [SignPath's GitHub integration](https://docs.signpath.io/trusted-build-systems/github) for this repository, GitHub-hosted runners and protected release tags. Restrict the trusted workflow, artifact names and permitted file types. Separate test and production policies and require reviewer approval for production.
2. Use a protected GitHub environment for signing. Keep the SignPath token in its secrets and project and policy identifiers in variables. Never expose signing access to pull requests. Pin the official signing action to a reviewed commit. Keep private keys in SignPath.
3. After checks pass, upload the two release EXEs as an unsigned workflow artifact. Submit its artifact ID for signing, wait for completion and verify both returned files with `signtool verify /pa /all /v`. Check the expected publisher and trusted timestamp. Fail closed on rejection, timeout or invalid signatures.
4. Package those same signed binaries into both ZIP and MSI. Submit the MSI as a second workflow artifact for signing. Verify the signed MSI before running the installation and payload checks. The ZIP contains signed EXEs and requires no Authenticode signature of its own.
5. Regenerate both `.sha256` sidecars and `SHA256SUMS.txt` **after** replacing the unsigned MSI. Validate the Scoop and WinGet hashes against the final files. Upload only that final release set for attestation and publication. Do not change any bytes after attestation.
