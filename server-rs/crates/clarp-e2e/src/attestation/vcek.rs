//! AMD VCEK profile. Only inspect vendor extensions after webpki authenticates the leaf.
use super::SnpReport;
use crate::{Error, Result};
use ring::digest::{SHA256, digest};
use rustls_pki_types::{
    AlgorithmIdentifier, CertificateDer, InvalidSignature, SignatureVerificationAlgorithm,
    UnixTime, alg_id,
};
use webpki::{
    EndEntityCert, ExtendedKeyUsageValidator, KeyPurposeIdIter, anchor_from_trusted_cert,
    ring::RSA_PSS_2048_8192_SHA384_LEGACY_KEY as PSS,
};

// AMD encodes the default trailerField explicitly. webpki matches AlgorithmIdentifiers
// byte for byte. Accept precisely that second encoding with identical ring validation.
#[derive(Debug)]
struct AmdPss;
impl SignatureVerificationAlgorithm for AmdPss {
    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::RSA_ENCRYPTION
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        AlgorithmIdentifier::from_slice(&[
            0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a, 0x30, 0x39, 0xa0,
            0x0f, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02,
            0x05, 0x00, 0xa1, 0x1c, 0x30, 0x1a, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d,
            0x01, 0x01, 0x08, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
            0x02, 0x02, 0x05, 0x00, 0xa2, 0x03, 0x02, 0x01, 0x30, 0xa3, 0x03, 0x02, 0x01, 0x01,
        ])
    }

    fn verify_signature(
        &self,
        key: &[u8],
        msg: &[u8],
        sig: &[u8],
    ) -> std::result::Result<(), InvalidSignature> {
        PSS.verify_signature(key, msg, sig)
    }
}

struct NoExtendedUsage;

impl ExtendedKeyUsageValidator for NoExtendedUsage {
    fn validate(
        &self,
        mut purposes: KeyPurposeIdIter<'_, '_>,
    ) -> std::result::Result<(), webpki::Error> {
        if purposes.next().transpose()?.is_some() {
            return Err(webpki::Error::UnsupportedCriticalExtension);
        }
        Ok(())
    }
}

pub(super) fn authenticate(
    bytes: &[u8],
    report: &SnpReport,
    vcek: &[u8],
    ask: &[u8],
    ark: &[u8],
    pin: &[u8; 32],
) -> Result<()> {
    if digest(&SHA256, ark).as_ref() != pin {
        return Err(Error::Policy);
    }
    let root = CertificateDer::from(ark);
    let anchors = [anchor_from_trusted_cert(&root).map_err(|_| Error::Format)?];
    let issuers = [CertificateDer::from(ask)];
    let leaf = CertificateDer::from(vcek);
    let cert = EndEntityCert::try_from(&leaf).map_err(|_| Error::Format)?;
    let path = cert
        .verify_for_usage(
            &[PSS, &AmdPss],
            &anchors,
            &issuers,
            UnixTime::now(),
            // The VCEK profile has no EKU. Do not accept TLS-only certificates.
            NoExtendedUsage,
            None,
            None,
        )
        .map_err(|_| Error::Authentication)?;
    if path.intermediate_certificates().count() != 1 {
        return Err(Error::Policy);
    }
    check_extensions(vcek, report)?;
    let (signed, signature) = bytes.split_at(672);
    cert.verify_signature(
        webpki::ring::ECDSA_P384_SHA384,
        signed,
        &der_signature(signature)?,
    )
    .map_err(|_| Error::Authentication)
}

// SNP puts each unsigned little-endian coordinate into a 72-byte slot.
fn der_signature(signature: &[u8]) -> Result<Vec<u8>> {
    if signature[144..].iter().any(|&b| b != 0) {
        return Err(Error::Format);
    }
    let mut out = vec![0x30, 0];
    for slot in signature[..144].as_chunks::<72>().0 {
        let n = slot
            .iter()
            .rposition(|&b| b != 0)
            .ok_or(Error::Authentication)?
            + 1;
        if n > 48 {
            return Err(Error::Format);
        }
        let sign = slot[n - 1] >> 7;
        out.extend([2, n as u8 + sign]);
        if sign != 0 {
            out.push(0);
        }
        out.extend(slot[..n].iter().rev());
    }
    out[1] = (out.len() - 2) as u8;
    Ok(out)
}

// webpki doesn't expose custom extensions. Walk only definite-length fields of
// the authenticated v3 certificate, never search for OIDs in arbitrary bytes.
fn take<'a>(input: &mut &'a [u8], tag: u8) -> Result<&'a [u8]> {
    let rest = input.strip_prefix(&[tag]).ok_or(Error::Format)?;
    let (len, body) = match rest {
        [n @ 0..=127, tail @ ..] => (*n as usize, tail),
        [0x81, n @ 128..=255, tail @ ..] => (*n as usize, tail),
        [0x82, hi, lo, tail @ ..] if *hi != 0 => (u16::from_be_bytes([*hi, *lo]) as usize, tail),
        _ => return Err(Error::Format),
    };
    let (field, tail) = body.split_at_checked(len).ok_or(Error::Format)?;
    *input = tail;
    Ok(field)
}

const AMD_HWID: &[u8] = b"\x2b\x06\x01\x04\x01\x9c\x78\x01\x04";
const AMD_SPL: &[u8] = b"\x2b\x06\x01\x04\x01\x9c\x78\x01\x03";

fn check_extensions(mut der: &[u8], report: &SnpReport) -> Result<()> {
    let mut cert = take(&mut der, 0x30)?;
    let mut tbs = take(&mut cert, 0x30)?;
    // version, serial, signature, issuer, validity, subject, SPKI
    for tag in [0xa0, 2, 0x30, 0x30, 0x30, 0x30, 0x30] {
        take(&mut tbs, tag)?;
    }
    let mut explicit = take(&mut tbs, 0xa3)?;
    let mut extensions = take(&mut explicit, 0x30)?;
    let mut chip = None;
    let mut spl = [None; 8];
    while !extensions.is_empty() {
        let mut ext = take(&mut extensions, 0x30)?;
        let oid = take(&mut ext, 6)?;
        if ext.first() == Some(&1) {
            take(&mut ext, 1)?;
        }
        let value = take(&mut ext, 4)?;
        if !ext.is_empty() {
            return Err(Error::Format);
        }
        if oid == AMD_HWID {
            if chip.replace(value).is_some() {
                return Err(Error::Format);
            }
        } else if let Some([component @ 1..=8]) = oid.strip_prefix(AMD_SPL) {
            let svn = match value {
                [2, 1, n @ 0..=127] | [2, 2, 0, n @ 128..=255] => *n,
                _ => return Err(Error::Format),
            };
            // SPL 3 is SNP. SPL 4..7 precede SNP in the report.
            let index = [0, 1, 6, 2, 3, 4, 5, 7][usize::from(*component) - 1];
            if spl[index].replace(svn).is_some() {
                return Err(Error::Format);
            }
        }
    }
    if chip != Some(report.chip_id.as_slice()) || spl != report.reported_tcb.map(Some) {
        return Err(Error::Policy);
    }
    Ok(())
}
