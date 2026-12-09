//! Sidebar order and pins. The movable destinations live in two groups (the top group and
//! "You"); an item moves inside its group. The order is stored as a comma-separated list
//! of destination names, pins as one boolean setting per destination.

/// The destinations that can move, by group, in their default order.
pub const GROUPS: [&[&str]; 2] = [
    &["Shorts", "Subscriptions"],
    &["History", "Playlists", "Watch later", "Downloads"],
];

fn known(name: &str) -> bool {
    GROUPS.iter().any(|g| g.contains(&name))
}

/// Keep only known destinations, each once; anything else (a hostile look file) is dropped.
pub fn sanitize(csv: &str) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for n in csv.split(',').map(str::trim) {
        if let Some(g) = GROUPS.iter().flat_map(|g| g.iter()).find(|g| **g == n)
            && !seen.contains(g)
        {
            seen.push(g);
        }
    }
    seen.join(",")
}

/// A group's items as the sidebar shows them: saved order first (missing items follow in
/// their default places), then pinned items moved to the top.
pub fn arrange(
    group: &[&'static str],
    order: &str,
    pinned: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    let saved: Vec<&str> = order.split(',').map(str::trim).collect();
    let mut out: Vec<&'static str> = Vec::new();
    for s in &saved {
        if let Some(g) = group.iter().find(|g| **g == *s)
            && !out.contains(g)
        {
            out.push(g);
        }
    }
    for g in group {
        if !out.contains(g) {
            out.push(g);
        }
    }
    out.sort_by_key(|n| !pinned(n));
    out
}

/// The new order after moving `name` one step (`delta` -1 up, +1 down) in its group.
/// Unknown names and moves past either end change nothing.
pub fn moved(order: &str, name: &str, delta: i32, pinned: impl Fn(&str) -> bool + Copy) -> String {
    let Some(group) = GROUPS.iter().find(|g| g.contains(&name)) else {
        return sanitize(order);
    };
    let mut items = arrange(group, order, pinned);
    let Some(i) = items.iter().position(|n| *n == name) else {
        return sanitize(order);
    };
    let j = i as i32 + delta;
    if j >= 0 && (j as usize) < items.len() {
        items.swap(i, j as usize);
    }
    // Other groups keep what they had.
    let mut all: Vec<&str> = Vec::new();
    for g in GROUPS {
        if g == *group {
            all.extend(items.iter().copied());
        } else {
            all.extend(arrange(g, order, |_| false));
        }
    }
    debug_assert!(all.iter().all(|n| known(n)));
    all.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_order_without_a_saved_one() {
        assert_eq!(arrange(GROUPS[1], "", |_| false), GROUPS[1]);
    }

    #[test]
    fn moving_down_swaps_inside_the_group_and_round_trips() {
        let o = moved("", "History", 1, |_| false);
        assert_eq!(
            arrange(GROUPS[1], &o, |_| false),
            ["Playlists", "History", "Watch later", "Downloads"]
        );
        // The top group is untouched.
        assert_eq!(arrange(GROUPS[0], &o, |_| false), GROUPS[0]);
        assert_eq!(sanitize(&o), o);
    }

    #[test]
    fn moves_past_the_ends_do_nothing() {
        assert_eq!(
            arrange(GROUPS[0], &moved("", "Shorts", -1, |_| false), |_| false),
            GROUPS[0]
        );
        assert_eq!(
            arrange(GROUPS[1], &moved("", "Downloads", 1, |_| false), |_| false),
            GROUPS[1]
        );
    }

    #[test]
    fn pinned_items_come_first_and_keep_their_order() {
        let pins = |n: &str| n == "Downloads" || n == "Playlists";
        assert_eq!(
            arrange(GROUPS[1], "", pins),
            ["Playlists", "Downloads", "History", "Watch later"]
        );
    }

    #[test]
    fn hostile_orders_are_cleaned() {
        assert_eq!(
            sanitize("History,../etc,History,Home,Shorts,<b>"),
            "History,Shorts"
        );
        assert_eq!(
            arrange(GROUPS[1], "Downloads,Nope,Downloads", |_| false),
            ["Downloads", "History", "Playlists", "Watch later"]
        );
    }
}
