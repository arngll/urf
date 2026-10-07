// SPDX-License-Identifier: ISC

use std::ops::Range;

use gf256::gf::gf256;
use proptest::prelude::*;
use twl2::fx25::TAGS;
use twl2::rs::RsCodec;

#[derive(Debug, Clone, Copy)]
enum Fill {
    Leading,
    Trailing,
}

#[derive(Debug, Clone, Copy)]
struct Code {
    nroots: usize,
    fcr: u8,
    data: usize,
    fill: Fill,
}

#[derive(Debug, Clone)]
struct Trial {
    code: Code,
    sent: [u8; 255],
    received: [u8; 255],
}

impl Code {
    fn k(self) -> usize {
        255 - self.nroots
    }

    fn t(self) -> usize {
        self.nroots / 2
    }

    fn fill(self) -> Range<usize> {
        match self.fill {
            Fill::Leading => 0..self.k() - self.data,
            Fill::Trailing => self.data..self.k(),
        }
    }

    fn rs(self) -> RsCodec {
        RsCodec::new(self.nroots, self.fcr, 1)
    }

    fn decode(self, block: &mut [u8; 255]) -> Option<usize> {
        self.rs().decode(block, self.fill()).ok()
    }

    fn transmitted(self, positions: Range<usize>) -> Vec<usize> {
        let fill = self.fill();
        positions
            .filter(|position| !fill.contains(position))
            .collect()
    }

    fn window(self, start: usize) -> Vec<usize> {
        self.transmitted(start..start + self.nroots + 1)
    }

    fn codeword(self, data: &[u8]) -> [u8; 255] {
        let mut block = [0; 255];
        let start = match self.fill {
            Fill::Leading => self.fill().end,
            Fill::Trailing => 0,
        };
        block[start..start + self.data].copy_from_slice(data);
        let parity = self.rs().encode(&block[..self.k()]);
        block[self.k()..].copy_from_slice(&parity);
        block
    }

    fn is_codeword(self, block: &[u8; 255]) -> bool {
        self.rs().encode(&block[..self.k()]) == block[self.k()..]
            && self.fill().all(|position| block[position] == 0)
    }

    fn generator(self) -> Vec<u8> {
        let mut unit = [0; 255];
        unit[self.k() - 1] = 1;
        let parity = self.rs().encode(&unit[..self.k()]);
        [&[1][..], &parity].concat()
    }
}

fn codes() -> impl Strategy<Value = Code> {
    let il2p_header = Code {
        nroots: 2,
        fcr: 0,
        data: 13,
        fill: Fill::Leading,
    };
    let fx25 = TAGS
        .iter()
        .map(|tag| Code {
            nroots: tag.check_bytes,
            fcr: 1,
            data: tag.k_radio,
            fill: Fill::Trailing,
        })
        .collect::<Vec<_>>();
    prop_oneof![
        Just(il2p_header),
        (1..=239usize).prop_map(|data| Code {
            nroots: 16,
            fcr: 0,
            data,
            fill: Fill::Leading,
        }),
        prop::sample::select(fx25),
    ]
}

fn corrupted(errors: impl Fn(Code) -> usize) -> impl Strategy<Value = Trial> {
    codes().prop_flat_map(move |code| {
        let count = errors(code);
        (
            prop::collection::vec(any::<u8>(), code.data),
            prop::sample::subsequence(code.transmitted(0..255), count),
            prop::collection::vec(1..=255u8, count),
        )
            .prop_map(move |(data, positions, magnitudes)| {
                let sent = code.codeword(&data);
                let mut received = sent;
                for (position, magnitude) in positions.into_iter().zip(magnitudes) {
                    received[position] ^= magnitude;
                }
                Trial {
                    code,
                    sent,
                    received,
                }
            })
    })
}

fn beside_neighbor() -> impl Strategy<Value = (Trial, [u8; 255])> {
    codes()
        .prop_flat_map(|code| {
            let starts = (0..255 - code.nroots)
                .filter(|&start| code.window(start).len() > code.t())
                .collect::<Vec<_>>();
            (Just(code), prop::sample::select(starts))
        })
        .prop_flat_map(|(code, start)| {
            (
                prop::collection::vec(any::<u8>(), code.data),
                1..=255u8,
                prop::sample::subsequence(code.window(start), code.t() + 1),
            )
                .prop_map(move |(data, scale, flipped)| {
                    let sent = code.codeword(&data);
                    let mut neighbor = sent;
                    for (offset, coefficient) in code.generator().into_iter().enumerate() {
                        neighbor[start + offset] ^=
                            u8::from(gf256::new(coefficient) * gf256::new(scale));
                    }
                    let mut received = sent;
                    for position in flipped {
                        received[position] = neighbor[position];
                    }
                    (
                        Trial {
                            code,
                            sent,
                            received,
                        },
                        neighbor,
                    )
                })
        })
}

fn differences(a: &[u8; 255], b: &[u8; 255]) -> usize {
    a.iter().zip(b).filter(|(a, b)| a != b).count()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_block_under_any_code_and_fill_corrects_at_most_t_symbols_outside_the_fill_or_fails(
        (nroots, fcr, fill) in (1..=64usize, any::<u8>()).prop_flat_map(|(nroots, fcr)| {
            let k = 255 - nroots;
            let fill = (0..=k).prop_flat_map(move |start| (start..=k).prop_map(move |end| start..end));
            (Just(nroots), Just(fcr), fill)
        }),
        received in prop::collection::vec(any::<u8>(), 255),
    ) {
        let received: [u8; 255] = received.try_into().unwrap();
        let mut block = received;
        if let Ok(corrected) = RsCodec::new(nroots, fcr, 1).decode(&mut block, fill.clone()) {
            prop_assert!(corrected <= nroots / 2);
            prop_assert_eq!(differences(&block, &received), corrected);
            prop_assert!(fill.clone().all(|position| block[position] == received[position]));
        }
    }

    #[test]
    fn t_errors_correct_to_the_sent_codeword(trial in corrupted(Code::t)) {
        let mut block = trial.received;
        prop_assert_eq!(trial.code.decode(&mut block), Some(trial.code.t()));
        prop_assert_eq!(block, trial.sent);
    }

    #[test]
    fn t_plus_one_errors_fail_or_reach_another_codeword(trial in corrupted(|code| code.t() + 1)) {
        let mut block = trial.received;
        if let Some(corrected) = trial.code.decode(&mut block) {
            prop_assert_ne!(block, trial.sent);
            prop_assert!(trial.code.is_codeword(&block));
            prop_assert!(corrected <= trial.code.t());
            prop_assert_eq!(corrected, differences(&block, &trial.received));
        }
    }

    #[test]
    fn t_plus_one_errors_reach_a_codeword_t_away_that_the_fill_admits((trial, neighbor) in beside_neighbor()) {
        let mut block = trial.received;
        let decoded = trial.code.decode(&mut block);
        if trial.code.fill().any(|position| neighbor[position] != 0) {
            prop_assert_eq!(decoded, None);
        } else {
            prop_assert_eq!(decoded, Some(trial.code.t()));
            prop_assert_eq!(block, neighbor);
        }
    }
}
