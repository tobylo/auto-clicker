use super::*;

fn key(code: u16) -> Held {
    Held::Key(Key::new(code).unwrap())
}

#[test]
fn every_key_and_button_has_a_cell_of_its_own_inside_the_table() {
    let table = Table::private();
    let mut items: Vec<Held> = Key::CODES.map(key).collect();
    items.extend(
        [
            Button::Left,
            Button::Right,
            Button::Middle,
            Button::Side,
            Button::Extra,
        ]
        .map(Held::Button),
    );
    for &item in &items {
        table.press(item);
    }
    let bytes = table.copy();
    assert_eq!(bytes.iter().filter(|&&byte| byte != 0).count(), items.len());
    assert_eq!(Owed::parse(&bytes).items().len(), items.len());
    for &item in &items {
        table.delivered(item);
        assert!(!table.owes(item));
    }
}

#[test]
fn a_hostile_table_yields_releases_of_real_keys_and_buttons_only() {
    let mut bytes = [0xffu8; TABLE_LEN];
    // Nothing owed at three places, so they are not in the answer.
    bytes[30] = 0;
    bytes[0x111] = 0;
    bytes[1] = 0;
    let owed = Owed::parse(&bytes);
    let keys = owed
        .items()
        .iter()
        .filter(|item| matches!(item, Held::Key(_)))
        .count();
    let buttons = owed
        .items()
        .iter()
        .filter(|item| matches!(item, Held::Button(_)))
        .count();
    // Keys 2..=248 but 30; buttons left, middle, side and extra.
    assert_eq!((keys, buttons), (246, 4));
    assert!(!owed.items().contains(&key(30)));
    // Code 0, 249..=0x10f, 0x115..=0x2ff: no key and no button.
    assert_eq!(owed.rejected, 1 + (0x10f - 249 + 1) + (0x2ff - 0x115 + 1));
}

#[test]
fn any_value_but_zero_owes_and_an_empty_table_owes_nothing() {
    assert!(Owed::parse(&[0; TABLE_LEN]).items().is_empty());
    let mut bytes = [0u8; TABLE_LEN];
    bytes[17] = 0x80;
    bytes[0x110] = 2;
    assert_eq!(
        Owed::parse(&bytes).items(),
        [key(17), Held::Button(Button::Left)]
    );
}

#[test]
fn the_section_maps_twice_onto_the_same_cells() {
    let section = Section::create().unwrap();
    let second = map(section.raw()).unwrap();
    section.table().press(key(17));
    assert!(second.owes(key(17)));
    second.delivered(key(17));
    assert!(!section.table().owes(key(17)));
}

/// The table's byte for `item`.
fn state(table: &Table, item: Held) -> u8 {
    table.copy()[usize::from(code(item))]
}

/// A table with `item` in `wanted`, reached by the run's and the pass's
/// own moves.
fn table_in(item: Held, wanted: u8) -> Table {
    let table = Table::private();
    if wanted != FREE {
        table.press(item);
    }
    if wanted == OWED || wanted == CLAIMED {
        assert!(table.missed(item));
    }
    if wanted == CLAIMED {
        assert!(table.claim(item));
    }
    assert_eq!(state(&table, item), wanted);
    table
}

const STATES: [u8; 4] = [FREE, HELD, OWED, CLAIMED];

#[test]
fn a_press_holds_from_every_state_and_wins_over_a_claim() {
    let w = key(17);
    for from in STATES {
        let table = table_in(w, from);
        table.press(w);
        assert_eq!(state(&table, w), HELD, "from {from}");
    }
    // The pass's release came back after the press: it lets the item go,
    // and the run still holds it.
    let table = table_in(w, CLAIMED);
    table.press(w);
    assert!(!table.settle(w, true));
    assert!(!table.settle(w, false));
    assert_eq!(state(&table, w), HELD);
}

#[test]
fn a_runs_release_moves_only_what_it_holds() {
    let w = key(17);
    for from in STATES {
        let delivered = table_in(w, from);
        delivered.delivered(w);
        let missed = table_in(w, from);
        let woke = missed.missed(w);
        if from == HELD {
            assert_eq!(state(&delivered, w), FREE);
            assert_eq!(state(&missed, w), OWED);
            assert!(woke, "only held to owed wakes the pass");
        } else {
            assert_eq!(state(&delivered, w), from, "delivered from {from}");
            assert_eq!(state(&missed, w), from, "missed from {from}");
            assert!(!woke, "missed from {from} woke the pass");
        }
    }
}

#[test]
fn the_pass_claims_only_what_is_owed_and_settles_only_what_it_claimed() {
    let w = key(17);
    for from in STATES {
        let table = table_in(w, from);
        assert_eq!(table.claim(w), from == OWED, "claim from {from}");
        for delivered in [true, false] {
            let table = table_in(w, from);
            let settled = table.settle(w, delivered);
            assert_eq!(settled, from == CLAIMED, "settle from {from}");
            let after = if !settled {
                from
            } else if delivered {
                FREE
            } else {
                OWED
            };
            assert_eq!(state(&table, w), after, "settle {delivered} from {from}");
        }
    }
}

#[test]
fn every_state_but_free_owes_to_the_watchdog_and_only_owed_to_the_pass() {
    let w = key(17);
    for from in STATES {
        let table = table_in(w, from);
        assert_eq!(table.owes(w), from != FREE, "from {from}");
        let owed = Owed::parse(&table.copy());
        assert_eq!(owed.items().len(), usize::from(from != FREE), "from {from}");
        let passed: &[Held] = if from == OWED { &[w] } else { &[] };
        assert_eq!(table.owed(), passed, "from {from}");
    }
}
