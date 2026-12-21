use crate::{Error, Result};
use ring::digest::{SHA512, digest};

#[derive(Debug)]
pub struct SnpReport {
    pub version: u32,
    pub guest_svn: u32,
    pub policy: u64,
    pub report_data: [u8; 64],
    pub measurement: [u8; 48],
    pub chip_id: [u8; 64],
    pub reported_tcb: [u8; 8],
    pub current_tcb: [u8; 8],
    pub launch_tcb: [u8; 8],
}

impl SnpReport {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 1184 {
            return Err(Error::Format);
        }
        fn field<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
            bytes[offset..offset + N]
                .try_into()
                .map_err(|_| Error::Format)
        }
        let version = u32::from_le_bytes(field(bytes, 0)?);
        // VMPL 0, ECDSA-P384-SHA384, VCEK, unmasked chip. Author key is optional.
        if !matches!(version, 2..=5)
            || u32::from_le_bytes(field(bytes, 48)?) != 0
            || u32::from_le_bytes(field(bytes, 52)?) != 1
            || u32::from_le_bytes(field(bytes, 72)?) > 1
        {
            return Err(Error::Policy);
        }
        Ok(Self {
            version,
            guest_svn: u32::from_le_bytes(field(bytes, 4)?),
            policy: u64::from_le_bytes(field(bytes, 8)?),
            current_tcb: field(bytes, 56)?,
            report_data: field(bytes, 80)?,
            measurement: field(bytes, 144)?,
            reported_tcb: field(bytes, 384)?,
            chip_id: field(bytes, 416)?,
            launch_tcb: field(bytes, 496)?,
        })
    }

    pub(super) fn check(
        &self,
        binding: &[u8; 64],
        measurement: &[u8; 48],
        svn: u32,
        minimum: &[u8; 8],
    ) -> Result<()> {
        const DEBUG: u64 = 1 << 19;
        let below_floor = |tcb: &[u8; 8]| tcb.iter().zip(minimum).any(|(a, b)| a < b);
        if self.policy & DEBUG != 0
            || self.chip_id == [0; 64]
            || self.guest_svn < svn
            || self.measurement != *measurement
            || self.measurement == [0; 48]
            || below_floor(&self.reported_tcb)
            || below_floor(&self.current_tcb)
            || below_floor(&self.launch_tcb)
            || digest(&SHA512, binding).as_ref() != self.report_data
        {
            return Err(Error::Policy);
        }
        Ok(())
    }
}
