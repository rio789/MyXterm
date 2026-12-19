//! Experimental Apple Screen Sharing SRP profile for security types 33 and 36.
//!
//! The profile is reverse engineered and has not been verified against a live Apple server.

use core::fmt;

use crypto_bigint::{U4096, Uint, const_monty_form, const_monty_params, modular::ConstMontyParams};
use pbkdf2::pbkdf2_hmac;
use rand_core::{OsRng, TryRngCore};
use sha2::{Digest, Sha256, Sha512};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

const PRIME_HEX: &str = concat!(
    "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD1",
    "29024E088A67CC74020BBEA63B139B22514A08798E3404DD",
    "EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245",
    "E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED",
    "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3D",
    "C2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F",
    "83655D23DCA3AD961C62F356208552BB9ED529077096966D",
    "670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B",
    "E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9",
    "DE2BCBF6955817183995497CEA956AE515D2261898FA0510",
    "15728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64",
    "ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7",
    "ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6B",
    "F12FFA06D98A0864D87602733EC86A64521F2B18177B200C",
    "BBE117577A615D6C770988C0BAD946E208E24FA074E5AB31",
    "43DB5BFCE0FD108E4B82D120A92108011A723C12A787E6D7",
    "88719A10BDBA5B2699C327186AF4E23C1A946834B6150BDA",
    "2583E9CA2AD44CE8DBBBC2DB04DE8EF92E8EFC141FBECAA6",
    "287C59474E6BC05D99B2964FA090C3A2233BA186515BE7ED",
    "1F612970CEE2D7AFB81BDD762170481CD0069127D5B05AA9",
    "93B4EA988D8FDDC186FFB7DC90A6C08F4DF435C934063199",
    "FFFFFFFFFFFFFFFF"
);

const_monty_params!(Group4096, U4096, PRIME_HEX);
const_monty_form!(Group4096Form, Group4096);

const MODULUS_BYTES: usize = 512;
const SALT_MIN: usize = 16;
const SALT_MAX: usize = 64;
const ITERATIONS_MIN: u64 = 1;
const ITERATIONS_MAX: u64 = 1_000_000;
const USERNAME_MAX: usize = 1024;
const PASSWORD_MAX: usize = 4096;
const OPTIONS_MAX: usize = 512;
const PRIVATE_BITS: u32 = 512;
const CHALLENGE_MAX: usize = 3 * MODULUS_BYTES + OPTIONS_MAX + 128;

/// Bounded type-33/type-36 SRP challenge fields from `%c%m%m%o%m%q%s`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub control: u8,
    pub modulus: Vec<u8>,
    pub generator: Vec<u8>,
    pub salt: Vec<u8>,
    pub server_public: Vec<u8>,
    pub iterations: u64,
    pub options: String,
}

/// SRP packet fields after challenge parsing. RSA1 wrapping remains outside this helper.
pub struct ClientResponse {
    pub client_public: Vec<u8>,
    pub client_proof: [u8; 64],
    pub options: String,
    pub client_random: [u8; 16],
    pub session_key: SessionKey,
}

impl Drop for ClientResponse {
    fn drop(&mut self) {
        self.client_proof.zeroize();
        self.client_random.zeroize();
    }
}

/// Builds the provisional type-36 cleartext identity envelope from the observed Apple profile.
/// The returned bytes are zeroized on drop because they contain the account name.
pub fn direct_identity_envelope(username: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    if username.is_empty() || username.len() > USERNAME_MAX || username.contains('\0') {
        return Err(Error::OutOfBounds);
    }
    let payload_len = 7usize
        .checked_add(username.len())
        .ok_or(Error::OutOfBounds)?;
    let payload_len = u32::try_from(payload_len).map_err(|_| Error::OutOfBounds)?;
    let username_len = u16::try_from(username.len()).map_err(|_| Error::OutOfBounds)?;
    let mut output = Zeroizing::new(Vec::with_capacity(8 + payload_len as usize));
    output.extend_from_slice(&(payload_len + 4).to_be_bytes());
    output.extend_from_slice(&payload_len.to_be_bytes());
    output.extend_from_slice(&0u16.to_be_bytes());
    output.extend_from_slice(&username_len.to_be_bytes());
    output.extend_from_slice(username.as_bytes());
    output.extend_from_slice(&0u16.to_be_bytes());
    output.push(0);
    Ok(output)
}

/// Failure categories intentionally avoid including secret or peer-controlled bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    UnsupportedProfile,
    OutOfBounds,
    InvalidPublicValue,
    InvalidProof,
    RandomUnavailable,
}

/// SRP session key. Its bytes are wiped when the value is dropped.
pub struct SessionKey([u8; 64]);

impl SessionKey {
    pub fn as_bytes(&self) -> &[u8; 64] {
        &self.0
    }

    /// The legacy record-layer wrapping key described by the provisional profile.
    pub fn wrap_key(&self) -> [u8; 16] {
        let digest = Zeroizing::new(Sha256::digest(self.0));
        let mut key = [0u8; 16];
        key.copy_from_slice(&digest[..16]);
        key
    }
}

impl fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionKey([REDACTED])")
    }
}

impl Drop for SessionKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Parse the challenge's inner `%c%m%m%o%m%q%s` grammar.
pub fn parse_challenge(input: &[u8]) -> Result<Challenge, Error> {
    if input.len() > CHALLENGE_MAX {
        return Err(Error::OutOfBounds);
    }
    let mut cursor = Cursor { input, pos: 0 };
    let control = cursor.u8()?;
    let modulus = cursor.u16_bytes(MODULUS_BYTES)?;
    let mut generator = cursor.u16_bytes(MODULUS_BYTES)?;
    // Big integers can be encoded with leading zero octets.
    if let Some(start) = generator.iter().position(|&b| b != 0) {
        generator.drain(..start);
    }
    let salt = cursor.u8_bytes(SALT_MAX)?;
    let wire_public = cursor.u16_bytes(MODULUS_BYTES)?;
    let mut server_public = vec![0; MODULUS_BYTES];
    server_public[MODULUS_BYTES - wire_public.len()..].copy_from_slice(&wire_public);
    let iterations = cursor.u64()?;
    let options = cursor.u16_bytes(OPTIONS_MAX)?;
    if cursor.pos != input.len() {
        return Err(Error::Malformed);
    }
    let options = core::str::from_utf8(&options).map_err(|_| Error::Malformed)?;
    if control != 0
        || !(SALT_MIN..=SALT_MAX).contains(&salt.len())
        || !(ITERATIONS_MIN..=ITERATIONS_MAX).contains(&iterations)
        || options.is_empty()
        || !options.is_ascii()
    {
        return Err(Error::UnsupportedProfile);
    }
    validate_group(&generator, &modulus, &server_public)?;
    Ok(Challenge {
        control,
        modulus,
        generator,
        salt,
        server_public,
        iterations,
        options: options.to_owned(),
    })
}

/// Derive the SRP values and attach the verbatim challenge options plus fresh packet randomness.
pub fn derive_response(
    username: &str,
    password: &[u8],
    challenge: &Challenge,
) -> Result<ClientResponse, Error> {
    validate_inputs(
        username,
        password,
        &challenge.salt,
        challenge.iterations,
        &challenge.generator,
        &challenge.modulus,
        &challenge.server_public,
    )?;
    if challenge.control != 0
        || challenge.options.is_empty()
        || challenge.options.len() > OPTIONS_MAX
        || !challenge.options.is_ascii()
    {
        return Err(Error::UnsupportedProfile);
    }
    let (client_public, client_proof, session_key) = derive(
        username,
        password,
        &challenge.salt,
        challenge.iterations,
        &challenge.generator,
        &challenge.modulus,
        &challenge.server_public,
    )?;
    let mut client_random = [0u8; 16];
    OsRng
        .try_fill_bytes(&mut client_random)
        .map_err(|_| Error::RandomUnavailable)?;
    Ok(ClientResponse {
        client_public,
        client_proof,
        options: challenge.options.clone(),
        client_random,
        session_key,
    })
}

/// Derive `(A, M1, K)` for the provisional shared type-33/type-36 profile.
///
/// `username` is bounded but is not part of this profile's SRP transcript, which hashes an empty identity.
/// Type 33's RSA identity envelope and type 36's identity field remain the caller's responsibility.
pub fn derive(
    username: &str,
    password: &[u8],
    salt: &[u8],
    iterations: u64,
    generator: &[u8],
    modulus: &[u8],
    server_public: &[u8],
) -> Result<(Vec<u8>, [u8; 64], SessionKey), Error> {
    validate_inputs(
        username,
        password,
        salt,
        iterations,
        generator,
        modulus,
        server_public,
    )?;
    let mut private_bytes = Zeroizing::new([0u8; 64]);
    let mut rng = OsRng;
    for _ in 0..4 {
        rng.try_fill_bytes(private_bytes.as_mut())
            .map_err(|_| Error::RandomUnavailable)?;
        if private_bytes.iter().any(|byte| *byte != 0) {
            let private = Uint::<8>::from_be_slice_truncated(private_bytes.as_ref(), PRIVATE_BITS);
            return derive_with_private(
                username,
                password,
                salt,
                iterations,
                server_public,
                private,
            );
        }
    }
    Err(Error::RandomUnavailable)
}

fn derive_with_private(
    username: &str,
    password: &[u8],
    salt: &[u8],
    iterations: u64,
    server_public: &[u8],
    private: Uint<8>,
) -> Result<(Vec<u8>, [u8; 64], SessionKey), Error> {
    let private = Zeroizing::new(private);
    if username.len() > USERNAME_MAX
        || password.len() > PASSWORD_MAX
        || !(SALT_MIN..=SALT_MAX).contains(&salt.len())
        || !(ITERATIONS_MIN..=ITERATIONS_MAX).contains(&iterations)
        || private.is_zero().to_bool()
    {
        return Err(Error::OutOfBounds);
    }
    let n = Group4096Form::MODULUS;
    let g = U4096::from(5u8);
    let b = U4096::from_be_slice_truncated(server_public, 4096);
    if server_public.len() != MODULUS_BYTES || b.is_zero().to_bool() || b >= n {
        return Err(Error::InvalidPublicValue);
    }

    let mut password_key = Zeroizing::new([0u8; 128]);
    let rounds = u32::try_from(iterations).map_err(|_| Error::OutOfBounds)?;
    pbkdf2_hmac::<Sha512>(password, salt, rounds, password_key.as_mut());
    let mut x_input = Zeroizing::new(Vec::with_capacity(1 + password_key.len() + 64));
    x_input.push(b':');
    x_input.extend_from_slice(password_key.as_ref());
    let inner_password_hash = Zeroizing::new(Sha512::digest(x_input.as_slice()));
    x_input.zeroize();
    let mut x_input = Zeroizing::new(Vec::with_capacity(salt.len() + 64));
    x_input.extend_from_slice(salt);
    x_input.extend_from_slice(&inner_password_hash);
    let x_hash = Zeroizing::new(Sha512::digest(x_input.as_slice()));
    x_input.zeroize();
    let x = Zeroizing::new(Uint::<8>::from_be_slice_truncated(&x_hash, PRIVATE_BITS));

    let n_pad = Group4096Form::MODULUS.to_be_bytes();
    let g_pad = g.to_be_bytes();
    let k_hash = Zeroizing::new(Sha512::digest([n_pad.as_ref(), g_pad.as_ref()].concat()));
    let k = U4096::from_be_slice_truncated(&k_hash, 4096);
    let a = Group4096Form::new(&g).pow_bounded_exp(&private, PRIVATE_BITS);
    let a_uint = a.retrieve();
    let a_bytes = a_uint.to_be_bytes();
    let b_bytes = b.to_be_bytes();
    let u_hash = Zeroizing::new(Sha512::digest(
        [a_bytes.as_ref(), b_bytes.as_ref()].concat(),
    ));
    let u = Zeroizing::new(Uint::<8>::from_be_slice_truncated(&u_hash, PRIVATE_BITS));
    if u.is_zero().to_bool() {
        return Err(Error::InvalidPublicValue);
    }

    let gx = Zeroizing::new(Group4096Form::new(&g).pow_bounded_exp(&x, PRIVATE_BITS));
    let k_gx = Zeroizing::new(Group4096Form::new(&k) * *gx);
    let base = Zeroizing::new(Group4096Form::new(&b) - *k_gx);
    let ux = Zeroizing::new(u.concatenating_mul(&x));
    let exponent: Zeroizing<Uint<128>> =
        Zeroizing::new(private.resize::<128>() + ux.resize::<128>());
    let shared = Zeroizing::new(base.pow_bounded_exp(&exponent, 1024).retrieve());
    if shared.is_zero().to_bool() {
        return Err(Error::InvalidPublicValue);
    }
    let shared_bytes = Zeroizing::new(shared.to_be_bytes());
    let session_hash = Zeroizing::new(Sha512::digest(shared_bytes.as_ref()));
    let mut session_key = Zeroizing::new([0u8; 64]);
    session_key.copy_from_slice(&session_hash);

    let hn = Sha512::digest(n_pad.as_ref());
    let hg = Sha512::digest(g_pad.as_ref());
    let mut proof_input = Zeroizing::new(Vec::with_capacity(64 * 4 + salt.len() + 64));
    for (left, right) in hn.iter().zip(hg.iter()) {
        proof_input.push(left ^ right);
    }
    proof_input.extend_from_slice(&Sha512::digest([]));
    proof_input.extend_from_slice(salt);
    proof_input.extend_from_slice(a_bytes.as_ref());
    proof_input.extend_from_slice(b_bytes.as_ref());
    proof_input.extend_from_slice(session_key.as_ref());
    let m1 = Sha512::digest(proof_input.as_slice());
    proof_input.zeroize();
    let mut client_proof = [0u8; 64];
    client_proof.copy_from_slice(&m1);

    Ok((
        a_bytes.as_ref().to_vec(),
        client_proof,
        SessionKey(*session_key),
    ))
}

/// Verify the server's SRP-6a `M2` proof using constant-time byte comparison.
pub fn verify_server_proof(
    client_public: &[u8],
    client_proof: &[u8; 64],
    session_key: &SessionKey,
    server_proof: &[u8],
) -> Result<(), Error> {
    if client_public.len() != MODULUS_BYTES || server_proof.len() != 64 {
        return Err(Error::Malformed);
    }
    let parsed_public = U4096::from_be_slice_truncated(client_public, 4096);
    if parsed_public.is_zero().to_bool() || parsed_public >= Group4096Form::MODULUS {
        return Err(Error::InvalidPublicValue);
    }
    let expected = Zeroizing::new(
        Sha512::new()
            .chain_update(client_public)
            .chain_update(client_proof)
            .chain_update(session_key.as_bytes())
            .finalize(),
    );
    if bool::from(expected.as_slice().ct_eq(server_proof)) {
        Ok(())
    } else {
        Err(Error::InvalidProof)
    }
}

fn validate_inputs(
    username: &str,
    password: &[u8],
    salt: &[u8],
    iterations: u64,
    generator: &[u8],
    modulus: &[u8],
    server_public: &[u8],
) -> Result<(), Error> {
    if username.len() > USERNAME_MAX
        || password.len() > PASSWORD_MAX
        || !(SALT_MIN..=SALT_MAX).contains(&salt.len())
        || !(ITERATIONS_MIN..=ITERATIONS_MAX).contains(&iterations)
    {
        return Err(Error::OutOfBounds);
    }
    validate_group(generator, modulus, server_public)
}

fn validate_group(generator: &[u8], modulus: &[u8], server_public: &[u8]) -> Result<(), Error> {
    if generator != [5] || modulus.len() != MODULUS_BYTES || server_public.len() != MODULUS_BYTES {
        return Err(Error::UnsupportedProfile);
    }
    let parsed_n = U4096::from_be_slice_truncated(modulus, 4096);
    let parsed_b = U4096::from_be_slice_truncated(server_public, 4096);
    if parsed_n != Group4096Form::MODULUS {
        return Err(Error::UnsupportedProfile);
    }
    if parsed_b.is_zero().to_bool() || parsed_b >= parsed_n {
        return Err(Error::InvalidPublicValue);
    }
    Ok(())
}

struct Cursor<'a> {
    input: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8], Error> {
        let end = self.pos.checked_add(len).ok_or(Error::Malformed)?;
        let value = self.input.get(self.pos..end).ok_or(Error::Malformed)?;
        self.pos = end;
        Ok(value)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        self.take(1)?.first().copied().ok_or(Error::Malformed)
    }

    fn u16(&mut self) -> Result<usize, Error> {
        let bytes = self.take(2)?;
        let value = u16::from_be_bytes([bytes[0], bytes[1]]);
        Ok(usize::from(value))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        let bytes = self.take(8)?;
        Ok(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn u8_bytes(&mut self, cap: usize) -> Result<Vec<u8>, Error> {
        let len = usize::from(self.u8()?);
        if len > cap {
            return Err(Error::OutOfBounds);
        }
        Ok(self.take(len)?.to_vec())
    }

    fn u16_bytes(&mut self, cap: usize) -> Result<Vec<u8>, Error> {
        let len = self.u16()?;
        if len > cap {
            return Err(Error::OutOfBounds);
        }
        Ok(self.take(len)?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTOR_B: &str = concat!(
        "D4169C08B78128F2C52DE731D10F415CAA75F178205FF3C76E1FB971E4A09CC1",
        "F19A80F6D9773FC09F83A8181026C2F9E5E1A7A192E792DB6BDA84C061173440",
        "AEB60E0DB5DCEE0C95F121259371C95619B0AD645D964F076585DACCAA5C56DA",
        "6EC5F0440B5E042166EBD1C80AD7F69AA0739F8CAF895D24CE719352A7FD093F",
        "2064AB8DA130DF1EA6D530FE5F52473388BEE279A4EA534BDA749CED08502ED4",
        "D9713F5E3438B72850D126EBA2BE6F5D53C97B48DBADDE803977A874FA393E32",
        "F5E7A8487F0EF6E3E4A28534D4D18F6E536803566CA12D8643F9EF085C03A81F",
        "E8AA32267F46A03D9CCE7D5C53219726EC28DF7F4B0C5602C94A5C830533A927",
        "EA12F8418CFEAA463A46B77205C95D9EABD124EB6B50F3D5C122236EF16DD34C",
        "3D7F2AE62EAB1A968236D08F3A0AC2EB7B044F1E8D4D1D2CEC7DFD4D82AC8E00",
        "626F1D35FE51ADDD32C6787BDAEB57467FBA467274FBAD4A3DF2C0216EDDEDCC",
        "4F1CC980C27FD2E1FAEF915EC0C95639F73AA786D56DC0B1CD578A3033255DA22",
        "C8D4CFE3600F5456A607DA22D23AE42636C38DE903C04DE05184918A514A83A553",
        "151D721B46867E4BB6211001DCA6DCF7287DA12C2ABA7DA2A23696893F704FDEF",
        "7421CAB79694E18B66B559F7618831D7F6F266874275883F944FFFCF038C0EA17",
        "DEF8DB7CA2D8D76C8229260776A5E2569D45CF6BA27B519B27CDFA7B5FC"
    );
    const VECTOR_A: &str = concat!(
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "000000000000000000000000000000000000000000000000000000000000007D"
    );
    const VECTOR_M1: &str = "1A206680BE92BC10D0AD8C6881572F99CAA27BF0001491F853705CBABED20D7080D2EA25A9F398A1560560CB92521B1870CBFA4CE2A7CCBDD5CB2114EFC924FA";
    const VECTOR_K: &str = "477644A18274B04439FFCD1953DD0F91B64F3CBF8E3FA71A449DE483D906E9A02B72372F55781A4CAE267CB9DBF5C0DFEBA5913FD205A850C56AF1F55E89D231";
    const VECTOR_M2: &str = "311005C4101013C40922D4D039E1616DB9EC9D0E28497AA9154A822366D08E0271A8E1F59B7938F328375A7A10F6445D22F8EDCC1A60F817E75EA151B4D21669";
    const VECTOR_WRAP: &str = "F1AF512E3468552918CBC623657589E7";

    fn from_hex<const N: usize>(hex: &str) -> [u8; N] {
        assert_eq!(hex.len(), N * 2);
        let mut out = [0u8; N];
        for (i, byte) in out.iter_mut().enumerate() {
            let start = i * 2;
            *byte = u8::from_str_radix(&hex[start..start + 2], 16).unwrap();
        }
        out
    }

    fn group() -> Vec<u8> {
        Group4096Form::MODULUS.to_be_bytes().as_ref().to_vec()
    }

    #[test]
    fn direct_identity_envelope_matches_the_bounded_type_36_profile() {
        let packet = direct_identity_envelope("alice").expect("type-36 identity");
        assert_eq!(
            packet.as_slice(),
            b"\0\0\0\x10\0\0\0\x0c\0\0\0\x05alice\0\0\0"
        );
        assert!(direct_identity_envelope("").is_err());
        assert!(direct_identity_envelope("user\0name").is_err());
        assert!(direct_identity_envelope(&"x".repeat(USERNAME_MAX + 1)).is_err());
    }

    #[test]
    fn deterministic_srp_vector() {
        let n = group();
        let b = from_hex::<512>(VECTOR_B);
        let salt: Vec<u8> = (0..32).collect();
        let private = Uint::<8>::from(3u8);
        let (a, m1, key) = derive_with_private("alice", b"correct horse", &salt, 2, &b, private)
            .expect("vector is valid");
        assert_eq!(a, from_hex::<512>(VECTOR_A));
        assert_eq!(m1, from_hex::<64>(VECTOR_M1));
        assert_eq!(key.as_bytes(), &from_hex::<64>(VECTOR_K));
        assert_eq!(key.wrap_key(), from_hex::<16>(VECTOR_WRAP));
        assert_eq!(
            verify_server_proof(&a, &m1, &key, &from_hex::<64>(VECTOR_M2)),
            Ok(())
        );
        let mut bad = from_hex::<64>(VECTOR_M2);
        bad[17] ^= 1;
        assert_eq!(
            verify_server_proof(&a, &m1, &key, &bad),
            Err(Error::InvalidProof)
        );
        assert_eq!(
            verify_server_proof(&vec![0; MODULUS_BYTES], &m1, &key, &bad),
            Err(Error::InvalidPublicValue)
        );
        assert_eq!(n.len(), MODULUS_BYTES);
    }

    #[test]
    fn parser_rejects_truncation_lengths_and_trailing_data() {
        let valid = challenge_bytes();
        for len in 0..valid.len() {
            assert!(
                parse_challenge(&valid[..len]).is_err(),
                "accepted prefix {len}"
            );
        }
        for len in 0..1200 {
            assert!(parse_challenge(&vec![0; len]).is_err());
        }
        let mut oversized = vec![0, 0xff, 0xff];
        assert_eq!(parse_challenge(&oversized), Err(Error::OutOfBounds));
        oversized.clear();
        let mut valid = challenge_bytes();
        valid.push(0);
        assert_eq!(parse_challenge(&valid), Err(Error::Malformed));
    }

    #[test]
    fn parses_padded_generator_and_short_public_value() {
        let mut wire = challenge_bytes();
        wire.splice(551..1065, [0, 1, 7]);
        wire.splice(515..518, [0, 2, 0, 5]);
        let parsed = parse_challenge(&wire).unwrap();
        assert_eq!(parsed.generator, [5]);
        assert_eq!(parsed.server_public.len(), 512);
        assert_eq!(parsed.server_public[511], 7);
    }

    #[test]
    fn parser_accepts_only_profile_values_and_bounded_costs() {
        let parsed = parse_challenge(&challenge_bytes()).expect("valid challenge");
        assert_eq!(parsed.generator, [5]);
        assert_eq!(parsed.iterations, 2);
        assert_eq!(parsed.options, "mda=SHA-512");

        let response =
            derive_response("alice", b"correct horse", &parsed).expect("valid challenge response");
        assert_eq!(response.options, parsed.options);
        assert_eq!(response.client_random.len(), 16);
        assert_eq!(response.client_public.len(), MODULUS_BYTES);

        let mut bad = challenge_bytes();
        let iterations_offset = 1 + 2 + MODULUS_BYTES + 2 + 1 + 1 + 32 + 2 + MODULUS_BYTES;
        bad[iterations_offset] = 1;
        assert_eq!(parse_challenge(&bad), Err(Error::UnsupportedProfile));

        let mut bad_control = challenge_bytes();
        bad_control[0] = 1;
        assert_eq!(
            parse_challenge(&bad_control),
            Err(Error::UnsupportedProfile)
        );

        let mut bad_group = challenge_bytes();
        bad_group[3] ^= 1;
        assert_eq!(parse_challenge(&bad_group), Err(Error::UnsupportedProfile));

        let mut bad_generator = challenge_bytes();
        bad_generator[517] = 4;
        assert_eq!(
            parse_challenge(&bad_generator),
            Err(Error::UnsupportedProfile)
        );

        let mut bad_options = challenge_bytes();
        *bad_options.last_mut().unwrap() = 0xff;
        assert_eq!(parse_challenge(&bad_options), Err(Error::Malformed));
    }

    #[test]
    fn derivation_rejects_untrusted_bounds_and_group_substitution() {
        let n = group();
        let b = from_hex::<512>(VECTOR_B);
        let salt = [7u8; 32];
        assert!(matches!(
            derive_with_private(
                "a".repeat(USERNAME_MAX + 1).as_str(),
                b"p",
                &salt,
                2,
                &b,
                Uint::ONE
            ),
            Err(Error::OutOfBounds)
        ));
        assert_eq!(
            validate_inputs("u", b"p", &salt, ITERATIONS_MAX + 1, &[5], &n, &b),
            Err(Error::OutOfBounds)
        );
        assert_eq!(
            validate_inputs("u", b"p", &salt, 2, &[2], &n, &b),
            Err(Error::UnsupportedProfile)
        );
        let mut zero_b = vec![0u8; 512];
        assert_eq!(
            validate_inputs("u", b"p", &salt, 2, &[5], &n, &zero_b),
            Err(Error::InvalidPublicValue)
        );
        zero_b[511] = 1;
        assert!(validate_inputs("u", b"p", &salt, 2, &[5], &n, &zero_b).is_ok());
    }

    fn challenge_bytes() -> Vec<u8> {
        let n = group();
        let b = from_hex::<512>(VECTOR_B);
        let mut bytes = vec![0];
        bytes.extend_from_slice(&512u16.to_be_bytes());
        bytes.extend_from_slice(&n);
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.push(5);
        bytes.push(32);
        bytes.extend(0..32);
        bytes.extend_from_slice(&512u16.to_be_bytes());
        bytes.extend_from_slice(&b);
        bytes.extend_from_slice(&2u64.to_be_bytes());
        bytes.extend_from_slice(&11u16.to_be_bytes());
        bytes.extend_from_slice(b"mda=SHA-512");
        bytes
    }
}
