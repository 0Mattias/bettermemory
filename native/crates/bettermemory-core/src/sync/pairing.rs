//! Two devices show each other their public keys, and one person checks
//! that nothing between them changed either.
//!
//! The devices talk over SSH, which has already checked who is at each
//! end. This checks again, for the case where a host key was accepted
//! unseen: both screens show six words, and the person says they match.
//!
//! The words are 48 bits, short enough to compare. Were they a hash of the
//! two keys alone, someone in between could try keys at leisure until both
//! screens matched: a match between two sides it chooses takes some 2^24
//! tries, not 2^48. So the exchange is the one Bluetooth's numeric
//! comparison uses. The first device commits to its key and a random
//! number, the second sends its own, and only then does the first show
//! what it committed to:
//!
//! 1. first to second: [`Opening::commitment`];
//! 2. second to first: [`Answer`];
//! 3. first to second: [`Reveal`], which must be what was committed to.
//!
//! Whoever is in between has to choose before it sees the number the words
//! depend on, and gets one guess in 2^48 for each time a person compares.

use std::io;

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::device::PublicKey;

/// How many words a person compares.
pub const WORDS: usize = 6;

/// A random number used once.
pub type Nonce = [u8; 32];

fn draw() -> io::Result<Nonce> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(nonce)
}

/// A SHA-256 over parts of fixed length, under what it is for.
fn hash(what: &[u8; 32], parts: &[&[u8; 32]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(what);
    for part in parts {
        hash.update(part);
    }
    hash.finalize().into()
}

const COMMITMENT: &[u8; 32] = b"bettermemory pairing 1 commit   ";
const COMPARISON: &[u8; 32] = b"bettermemory pairing 1 compare  ";

/// The second message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub key: PublicKey,
    pub nonce: Nonce,
}

/// The third.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reveal {
    pub key: PublicKey,
    pub nonce: Nonce,
}

/// The first device's side, before the other has answered.
#[derive(Debug)]
pub struct Opening {
    own: Reveal,
}

impl Opening {
    pub fn new(own: PublicKey) -> io::Result<Opening> {
        Ok(Opening::with(own, draw()?))
    }

    #[doc(hidden)]
    pub fn with(own: PublicKey, nonce: Nonce) -> Opening {
        Opening {
            own: Reveal { key: own, nonce },
        }
    }

    /// The first message.
    pub fn commitment(&self) -> [u8; 32] {
        committed(&self.own)
    }

    /// What to send once the other has answered, and the words to show. An
    /// opening answers once: another try commits anew.
    pub fn reveal(self, answer: &Answer) -> (Reveal, [&'static str; WORDS]) {
        (self.own, words(&self.own, answer))
    }
}

/// The second device's side, once it holds a commitment.
#[derive(Debug)]
pub struct Answering {
    commitment: [u8; 32],
    own: Answer,
}

impl Answering {
    pub fn new(own: PublicKey, commitment: [u8; 32]) -> io::Result<Answering> {
        Ok(Answering::with(own, commitment, draw()?))
    }

    #[doc(hidden)]
    pub fn with(own: PublicKey, commitment: [u8; 32], nonce: Nonce) -> Answering {
        Answering {
            commitment,
            own: Answer { key: own, nonce },
        }
    }

    /// The second message.
    pub fn answer(&self) -> Answer {
        self.own
    }

    /// The first device's key and the words to show, or None when it shows
    /// something else than it committed to.
    pub fn check(self, reveal: &Reveal) -> Option<(PublicKey, [&'static str; WORDS])> {
        bool::from(committed(reveal).ct_eq(&self.commitment))
            .then(|| (reveal.key, words(reveal, &self.own)))
    }
}

fn committed(reveal: &Reveal) -> [u8; 32] {
    hash(COMMITMENT, &[&reveal.key.to_bytes(), &reveal.nonce])
}

fn words(first: &Reveal, second: &Answer) -> [&'static str; WORDS] {
    let digest = hash(
        COMPARISON,
        &[
            &first.key.to_bytes(),
            &second.key.to_bytes(),
            &first.nonce,
            &second.nonce,
        ],
    );
    std::array::from_fn(|i| LIST[usize::from(digest[i])])
}

/// 256 English words, any two at least three letters apart. Both devices
/// must hold the same list, so it is part of the format.
#[rustfmt::skip]
pub const LIST: [&str; 256] = [
    "acorn", "album", "alligator", "almond", "amber", "anchor", "ankle", "antelope",
    "armadillo", "arrow", "asparagus", "aspen", "astronaut", "atlas", "attic", "autumn",
    "avocado", "badge", "balloon", "bamboo", "banjo", "barrel", "basket", "bathtub", "beacon",
    "beaver", "bicycle", "biscuit", "blossom", "blueberry", "bonfire", "boomerang", "bottle",
    "boulder", "branch", "breeze", "brick", "broccoli", "bubble", "buffalo", "buffet",
    "bulldozer", "button", "cabbage", "cabin", "cactus", "calendar", "camera", "canoe",
    "carousel", "carpet", "castle", "cedar", "cello", "cheetah", "cherry", "chimney",
    "chipmunk", "cinnamon", "circus", "coconut", "coffee", "comet", "compass", "copper",
    "coral", "cowboy", "crater", "cricket", "crystal", "cucumber", "cupboard", "curtain",
    "cushion", "daisy", "desert", "diamond", "dinner", "dinosaur", "dolphin", "domino",
    "dragon", "drummer", "eagle", "earring", "echo", "eclipse", "eggplant", "elbow", "elephant",
    "emerald", "engine", "fabric", "falcon", "feather", "fiddle", "firefly", "flamingo",
    "flute", "fossil", "fountain", "fridge", "frost", "furnace", "galaxy", "garden", "garlic",
    "gazelle", "geranium", "giraffe", "glacier", "glove", "goblet", "gorilla", "granite",
    "granola", "grape", "guitar", "hammock", "harbor", "harvest", "hazel", "hedgehog", "helmet",
    "heron", "honey", "horizon", "iceberg", "igloo", "indigo", "island", "ivory", "jaguar",
    "jigsaw", "jungle", "kangaroo", "kayak", "keyboard", "kitchen", "kiwi", "koala", "ladder",
    "lagoon", "lantern", "lavender", "leopard", "library", "lizard", "lobster", "locket",
    "lollipop", "macaroni", "magnet", "magnolia", "mandolin", "marble", "marigold", "meadow",
    "meteor", "mirror", "mitten", "mosaic", "muffin", "mushroom", "mustard", "napkin",
    "necklace", "nectar", "needle", "nickel", "notebook", "notepad", "nutmeg", "oasis", "ocean",
    "octopus", "onion", "orchid", "ostrich", "otter", "palace", "pancake", "panda", "paper",
    "parsley", "peacock", "peanut", "pelican", "pencil", "penguin", "piano", "pickle", "pigeon",
    "pillow", "pirate", "popcorn", "potato", "prairie", "pumpkin", "puzzle", "pyramid",
    "quartz", "quiver", "rabbit", "raccoon", "radish", "raven", "rhubarb", "ribbon", "robot",
    "sailboat", "sapphire", "satchel", "scarf", "scorpion", "seahorse", "shovel", "silver",
    "skyline", "sofa", "spider", "spinach", "sponge", "squirrel", "stadium", "starfish",
    "statue", "suitcase", "sunset", "tadpole", "teapot", "terrace", "thunder", "tiger",
    "tornado", "tortoise", "tractor", "treasure", "triangle", "trumpet", "tunnel", "turtle",
    "ukulele", "umbrella", "vanilla", "violin", "volcano", "waffle", "walnut", "whistle",
    "windmill", "window", "yogurt", "zebra", "zeppelin", "zucchini",
];
