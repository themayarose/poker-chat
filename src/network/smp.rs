use std::sync::OnceLock;

use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// RFC 3526, 1536 bit MODP group. The generator is 2.
const P_HEX: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA237327FFFFFFFFFFFFFFFF";

#[derive(Debug, PartialEq)]
pub enum SmpError {
    InvalidValue,
    ProofFailed,
}

impl std::fmt::Display for SmpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SmpError::InvalidValue => write!(f, "value out of range"),
            SmpError::ProofFailed => write!(f, "proof verification failed"),
        }
    }
}

type Result<T> = std::result::Result<T, SmpError>;

// The four messages. The field names are the ones used by the spec.
#[derive(Clone, Serialize, Deserialize)]
pub struct Msg1 {
    pub g2a: BigUint, pub c2: BigUint, pub d2: BigUint,
    pub g3a: BigUint, pub c3: BigUint, pub d3: BigUint,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Msg2 {
    pub g2b: BigUint, pub c2: BigUint, pub d2: BigUint,
    pub g3b: BigUint, pub c3: BigUint, pub d3: BigUint,
    pub pb: BigUint, pub qb: BigUint,
    pub cp: BigUint, pub d5: BigUint, pub d6: BigUint,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Msg3 {
    pub pa: BigUint, pub qa: BigUint,
    pub cp: BigUint, pub d5: BigUint, pub d6: BigUint,
    pub ra: BigUint, pub cr: BigUint, pub d7: BigUint,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Msg4 {
    pub rb: BigUint, pub cr: BigUint, pub d7: BigUint,
}

// Group arithmetic.
struct Group {
    p: BigUint,
    q: BigUint,
    g: BigUint,
}

fn group() -> &'static Group {
    static GROUP: OnceLock<Group> = OnceLock::new();

    GROUP.get_or_init(|| {
        let p = BigUint::parse_bytes(P_HEX.as_bytes(), 16).unwrap();
        let q = (&p - 1u32) >> 1usize;

        Group { p, q, g: BigUint::from(2u32) }
    })
}

fn exp_g(e: &BigUint) -> BigUint {
    group().g.modpow(e, &group().p)
}

fn exp(base: &BigUint, e: &BigUint) -> BigUint {
    base.modpow(e, &group().p)
}

fn mul(a: &BigUint, b: &BigUint) -> BigUint {
    (a * b) % &group().p
}

// p is prime, so the inverse is b^(p-2).
fn div(a: &BigUint, b: &BigUint) -> BigUint {
    mul(a, &b.modpow(&(&group().p - 2u32), &group().p))
}

// r - a * c (mod q), for inputs of any size.
fn sub_q(r: &BigUint, a: &BigUint, c: &BigUint) -> BigUint {
    let q = &group().q;

    ((r % q) + q - ((a % q) * (c % q)) % q) % q
}

// The spec asks for 1536 bit random exponents. The randomness comes from the
// same provider rustls uses for the TLS handshake.
fn rand_exp() -> BigUint {
    static RNG: OnceLock<&'static dyn rustls::crypto::SecureRandom> = OnceLock::new();

    let rng = *RNG.get_or_init(|| rustls::crypto::ring::default_provider().secure_random);

    loop {
        let mut bytes = [0u8; 192];

        if rng.fill(&mut bytes).is_err() {
            panic!("The system random number generator failed.");
        }

        let candidate = BigUint::from_bytes_be(&bytes);

        if (&candidate % &group().q).bits() != 0 {
            return candidate;
        }
    }
}

// SHA256(tag || MPI || MPI ...), where an MPI is a 4 byte big endian length
// followed by the minimal big endian bytes. This is the spec's hash function.
fn hash(tag: u8, values: &[&BigUint]) -> BigUint {
    let mut data = vec![tag];

    for value in values {
        let bytes = if value.bits() == 0 { vec![] } else { value.to_bytes_be() };

        data.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        data.extend_from_slice(&bytes);
    }

    BigUint::from_bytes_be(Sha256::digest(&data).as_slice())
}

// Validation. Sizes are checked first, so nothing huge ever reaches modpow.
fn is_element(x: &BigUint) -> bool {
    x.bits() <= 1536
        && *x >= BigUint::from(2u32)
        && *x <= &group().p - 2u32
        && exp(x, &group().q) == BigUint::from(1u32)
}

fn check_elements(xs: &[&BigUint]) -> Result<()> {
    if xs.iter().all(|x| is_element(x)) { Ok(()) } else { Err(SmpError::InvalidValue) }
}

fn check_exponents(xs: &[&BigUint]) -> Result<()> {
    if xs.iter().all(|x| **x < group().q) { Ok(()) } else { Err(SmpError::InvalidValue) }
}

fn check_hashes(xs: &[&BigUint]) -> Result<()> {
    if xs.iter().all(|x| x.bits() <= 256) { Ok(()) } else { Err(SmpError::InvalidValue) }
}

fn check(proof_holds: bool) -> Result<()> {
    if proof_holds { Ok(()) } else { Err(SmpError::ProofFailed) }
}

// Constant time comparison, for the final verdict.
fn same(a: &BigUint, b: &BigUint) -> bool {
    let (a, b) = (a.to_bytes_be(), b.to_bytes_be());

    if a.len() != b.len() {
        return false;
    }

    a.iter().zip(b.iter()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

// Initiator (the client). It sent Msg1 and waits for Msg2.
pub struct AwaitingMsg2 {
    x: BigUint,
    a2: BigUint,
    a3: BigUint,
}

// Initiator. It sent Msg3 and waits for Msg4.
pub struct AwaitingMsg4 {
    g3b: BigUint,
    pa_over_pb: BigUint,
    qa_over_qb: BigUint,
    a3: BigUint,
}

// Responder (the server). It sent Msg2 and waits for Msg3.
pub struct AwaitingMsg3 {
    g3a: BigUint,
    g2: BigUint,
    g3: BigUint,
    b3: BigUint,
    pb: BigUint,
    qb: BigUint,
}

impl AwaitingMsg2 {
    pub fn start(secret: &[u8; 32]) -> (Self, Msg1) {
        let (a2, a3) = (rand_exp(), rand_exp());
        let (r2, r3) = (rand_exp(), rand_exp());

        let c2 = hash(1, &[&exp_g(&r2)]);
        let d2 = sub_q(&r2, &a2, &c2);
        let c3 = hash(2, &[&exp_g(&r3)]);
        let d3 = sub_q(&r3, &a3, &c3);

        let msg1 = Msg1 { g2a: exp_g(&a2), c2, d2, g3a: exp_g(&a3), c3, d3 };

        (AwaitingMsg2 { x: BigUint::from_bytes_be(secret), a2, a3 }, msg1)
    }

    pub fn on_msg2(self, msg2: Msg2) -> Result<(AwaitingMsg4, Msg3)> {
        let AwaitingMsg2 { x, a2, a3 } = self;
        let Msg2 { g2b, c2, d2, g3b, c3, d3, pb, qb, cp, d5, d6 } = msg2;

        check_elements(&[&g2b, &g3b, &pb, &qb])?;
        check_exponents(&[&d2, &d3, &d5, &d6])?;
        check_hashes(&[&c2, &c3, &cp])?;
        check(c2 == hash(3, &[&mul(&exp_g(&d2), &exp(&g2b, &c2))]))?;
        check(c3 == hash(4, &[&mul(&exp_g(&d3), &exp(&g3b, &c3))]))?;

        let g2 = exp(&g2b, &a2);
        let g3 = exp(&g3b, &a3);

        check(cp == hash(5, &[
            &mul(&exp(&g3, &d5), &exp(&pb, &cp)),
            &mul(&mul(&exp_g(&d5), &exp(&g2, &d6)), &exp(&qb, &cp)),
        ]))?;

        let (r4, r5, r6, r7) = (rand_exp(), rand_exp(), rand_exp(), rand_exp());

        let pa = exp(&g3, &r4);
        let qa = mul(&exp_g(&r4), &exp(&g2, &x));
        let cp_a = hash(6, &[&exp(&g3, &r5), &mul(&exp_g(&r5), &exp(&g2, &r6))]);
        let d5_a = sub_q(&r5, &r4, &cp_a);
        let d6_a = sub_q(&r6, &x, &cp_a);

        let qa_over_qb = div(&qa, &qb);
        let ra = exp(&qa_over_qb, &a3);
        let cr = hash(7, &[&exp_g(&r7), &exp(&qa_over_qb, &r7)]);
        let d7 = sub_q(&r7, &a3, &cr);

        let pa_over_pb = div(&pa, &pb);
        let msg3 = Msg3 { pa, qa, cp: cp_a, d5: d5_a, d6: d6_a, ra, cr, d7 };

        Ok((AwaitingMsg4 { g3b, pa_over_pb, qa_over_qb, a3 }, msg3))
    }
}

impl AwaitingMsg4 {
    // Ok(true) means both secrets are equal.
    pub fn on_msg4(self, msg4: Msg4) -> Result<bool> {
        let Msg4 { rb, cr, d7 } = msg4;

        check_elements(&[&rb])?;
        check_exponents(&[&d7])?;
        check_hashes(&[&cr])?;
        check(cr == hash(8, &[
            &mul(&exp_g(&d7), &exp(&self.g3b, &cr)),
            &mul(&exp(&self.qa_over_qb, &d7), &exp(&rb, &cr)),
        ]))?;

        Ok(same(&exp(&rb, &self.a3), &self.pa_over_pb))
    }
}

impl AwaitingMsg3 {
    pub fn on_msg1(secret: &[u8; 32], msg1: Msg1) -> Result<(Self, Msg2)> {
        let Msg1 { g2a, c2, d2, g3a, c3, d3 } = msg1;

        check_elements(&[&g2a, &g3a])?;
        check_exponents(&[&d2, &d3])?;
        check_hashes(&[&c2, &c3])?;
        check(c2 == hash(1, &[&mul(&exp_g(&d2), &exp(&g2a, &c2))]))?;
        check(c3 == hash(2, &[&mul(&exp_g(&d3), &exp(&g3a, &c3))]))?;

        let y = BigUint::from_bytes_be(secret);
        let (b2, b3) = (rand_exp(), rand_exp());
        let (r2, r3, r4, r5, r6) = (rand_exp(), rand_exp(), rand_exp(), rand_exp(), rand_exp());

        let c2_b = hash(3, &[&exp_g(&r2)]);
        let d2_b = sub_q(&r2, &b2, &c2_b);
        let c3_b = hash(4, &[&exp_g(&r3)]);
        let d3_b = sub_q(&r3, &b3, &c3_b);

        let g2 = exp(&g2a, &b2);
        let g3 = exp(&g3a, &b3);

        let pb = exp(&g3, &r4);
        let qb = mul(&exp_g(&r4), &exp(&g2, &y));
        let cp = hash(5, &[&exp(&g3, &r5), &mul(&exp_g(&r5), &exp(&g2, &r6))]);
        let d5 = sub_q(&r5, &r4, &cp);
        let d6 = sub_q(&r6, &y, &cp);

        let msg2 = Msg2 {
            g2b: exp_g(&b2), c2: c2_b, d2: d2_b,
            g3b: exp_g(&b3), c3: c3_b, d3: d3_b,
            pb: pb.clone(), qb: qb.clone(), cp, d5, d6,
        };

        Ok((AwaitingMsg3 { g3a, g2, g3, b3, pb, qb }, msg2))
    }

    // Returns Msg4 and the verdict. Msg4 must be sent even if the verdict is
    // false, otherwise the client would never find out.
    pub fn on_msg3(self, msg3: Msg3) -> Result<(Msg4, bool)> {
        let AwaitingMsg3 { g3a, g2, g3, b3, pb, qb } = self;
        let Msg3 { pa, qa, cp, d5, d6, ra, cr, d7 } = msg3;

        check_elements(&[&pa, &qa, &ra])?;
        check_exponents(&[&d5, &d6, &d7])?;
        check_hashes(&[&cp, &cr])?;
        check(cp == hash(6, &[
            &mul(&exp(&g3, &d5), &exp(&pa, &cp)),
            &mul(&mul(&exp_g(&d5), &exp(&g2, &d6)), &exp(&qa, &cp)),
        ]))?;

        let qa_over_qb = div(&qa, &qb);

        check(cr == hash(7, &[
            &mul(&exp_g(&d7), &exp(&g3a, &cr)),
            &mul(&exp(&qa_over_qb, &d7), &exp(&ra, &cr)),
        ]))?;

        let r7 = rand_exp();
        let rb = exp(&qa_over_qb, &b3);
        let cr_b = hash(8, &[&exp_g(&r7), &exp(&qa_over_qb, &r7)]);
        let d7_b = sub_q(&r7, &b3, &cr_b);

        let equal = same(&exp(&ra, &b3), &div(&pa, &pb));

        Ok((Msg4 { rb, cr: cr_b, d7: d7_b }, equal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(x: [u8; 32], y: [u8; 32]) -> (bool, bool) {
        let (initiator, msg1) = AwaitingMsg2::start(&x);
        let (responder, msg2) = AwaitingMsg3::on_msg1(&y, msg1).unwrap();
        let (initiator, msg3) = initiator.on_msg2(msg2).unwrap();
        let (msg4, responder_verdict) = responder.on_msg3(msg3).unwrap();

        (initiator.on_msg4(msg4).unwrap(), responder_verdict)
    }

    #[test]
    fn equal_secrets() {
        assert_eq!(run([1; 32], [1; 32]), (true, true));
    }

    #[test]
    fn different_secrets() {
        assert_eq!(run([1; 32], [2; 32]), (false, false));
    }

    #[test]
    fn invalid_element_is_rejected() {
        let (_, mut msg1) = AwaitingMsg2::start(&[1; 32]);
        msg1.g2a = BigUint::from(1u32);

        assert_eq!(AwaitingMsg3::on_msg1(&[1; 32], msg1).err(), Some(SmpError::InvalidValue));
    }

    #[test]
    fn tampered_proof_is_rejected() {
        let (_, mut msg1) = AwaitingMsg2::start(&[1; 32]);
        msg1.d2 = &msg1.d2 + 1u32;

        assert_eq!(AwaitingMsg3::on_msg1(&[1; 32], msg1).err(), Some(SmpError::ProofFailed));
    }
}
