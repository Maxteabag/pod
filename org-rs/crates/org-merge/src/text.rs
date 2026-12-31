//! Two versions of a text that were written from the same one, put together line by line.
use std::collections::HashMap;

/// So many lines may be another in two texts before they are taken for two texts, and not for two
/// versions of one. The time that it takes to compare them grows with the square of it, and so does
/// the memory.
const MOST_APART: usize = 2_000;

/// The text of both. What only one of them changed is taken over, and what both changed alike is
/// taken once. `None` where both changed the same place, each in its own way. Lines side by side
/// are one place. Whichever of the two is named first, the answer is the same.
pub fn lines(base: &str, mine: &str, theirs: &str) -> Option<String> {
    if mine == theirs || theirs == base {
        return Some(mine.to_string());
    }
    if mine == base {
        return Some(theirs.to_string());
    }
    let mut known = HashMap::new();
    let [base, mine, theirs] = [base, mine, theirs].map(|text| Lines::of(text, &mut known));
    let in_mine = kept(&base.names, &mine.names)?;
    let in_theirs = kept(&base.names, &theirs.names)?;

    let mut made = String::with_capacity(mine.text.len().max(theirs.text.len()));
    // How far each of the three has been read, in lines.
    let mut read = (0, 0, 0);
    let ends = (base.names.len(), mine.names.len(), theirs.names.len());
    while read != ends {
        let (at, at_mine, at_theirs) = read;
        // From here to the next line that all three have is one place, or none if that is here.
        let next = (at..ends.0).find_map(|line| Some((line, in_mine[line]?, in_theirs[line]?)));
        let (to, to_mine, to_theirs) = next.unwrap_or(ends);
        let was = base.span(at, to);
        let of_mine = mine.span(at_mine, to_mine);
        let of_theirs = theirs.span(at_theirs, to_theirs);
        if of_mine == of_theirs || of_theirs == was {
            made.push_str(of_mine);
        } else if of_mine == was {
            made.push_str(of_theirs);
        } else {
            return None;
        }
        read = (to, to_mine, to_theirs);
        if next.is_some() {
            made.push_str(base.span(to, to + 1));
            read = (to + 1, to_mine + 1, to_theirs + 1);
        }
    }
    Some(made)
}

/// A text in its lines, each with its end. Lines that say the same have the same number.
struct Lines<'a> {
    text: &'a str,
    /// Where each begins, and where the text ends.
    starts: Vec<usize>,
    names: Vec<u32>,
}

impl<'a> Lines<'a> {
    fn of(text: &'a str, known: &mut HashMap<&'a str, u32>) -> Self {
        let mut starts = vec![0];
        let mut names = Vec::new();
        let mut end = 0;
        for line in text.split_inclusive('\n') {
            end += line.len();
            starts.push(end);
            // No text that fits into memory has more lines than this can count.
            let new = u32::try_from(known.len()).unwrap_or(u32::MAX);
            names.push(*known.entry(line).or_insert(new));
        }
        Self {
            text,
            starts,
            names,
        }
    }

    fn span(&self, from: usize, to: usize) -> &'a str {
        &self.text[self.starts[from]..self.starts[to]]
    }
}

/// Where each line of `before` stands in `after`, if it was kept: as many as can be, in order.
/// `None` where the two have too little in common to be compared.
fn kept(before: &[u32], after: &[u32]) -> Option<Vec<Option<usize>>> {
    let same = |(a, b): &(&u32, &u32)| a == b;
    let begin = before.iter().zip(after).take_while(same).count();
    let (old, new) = (&before[begin..], &after[begin..]);
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(same)
        .count();
    let (old, new) = (&old[..old.len() - end], &new[..new.len() - end]);

    let mut places = vec![None; before.len()];
    for (line, place) in places[..begin].iter_mut().enumerate() {
        *place = Some(line);
    }
    for back in 1..=end {
        places[before.len() - back] = Some(after.len() - back);
    }
    for (in_old, in_new) in in_common(old, new)? {
        places[begin + in_old] = Some(begin + in_new);
    }
    Some(places)
}

/// The places that say the same in both, in order: what is left by the shortest way from the one
/// to the other, on which a line is either taken out or put in (Myers' greedy algorithm). A way
/// that took out `k` lines more than it put in is on diagonal `k`. `reached` has for each diagonal
/// how far into `old` the best way comes, and is counted from its middle, for `k` may be negative.
fn in_common(old: &[u32], new: &[u32]) -> Option<Vec<(usize, usize)>> {
    if old.is_empty() || new.is_empty() {
        return Some(Vec::new());
    }
    let most = (old.len() + new.len()).min(MOST_APART);
    let middle = most + 1;
    let mut reached = vec![0_u32; 2 * middle + 1];
    let mut ways: Vec<Vec<u32>> = Vec::new();
    for steps in 0..=most {
        ways.push(reached[middle - steps..=middle + steps].to_vec());
        for at in (middle - steps..=middle + steps).step_by(2) {
            let (_, mut x) = comes_from(&reached, at, middle, steps);
            let mut y = x + middle - at;
            while x < old.len() && y < new.len() && old[x] == new[y] {
                (x, y) = (x + 1, y + 1);
            }
            reached[at] = u32::try_from(x).ok()?;
            if x >= old.len() && y >= new.len() {
                return Some(way_back(old.len(), new.len(), &ways));
            }
        }
    }
    None
}

/// The diagonal from which the best way comes to this one with its last step, and how far into
/// `old` it is then.
fn comes_from(reached: &[u32], at: usize, middle: usize, steps: usize) -> (usize, usize) {
    let of = |at: usize| reached[at] as usize;
    let puts_in = at == middle - steps || (at != middle + steps && of(at - 1) < of(at + 1));
    if puts_in {
        (at + 1, of(at + 1))
    } else {
        (at - 1, of(at - 1) + 1)
    }
}

/// Goes the way that was found from its end to its beginning, and tells what it left in place.
/// `ways` says for each step how far the best ways had come before it.
fn way_back(mut x: usize, mut y: usize, ways: &[Vec<u32>]) -> Vec<(usize, usize)> {
    let mut places = Vec::new();
    for (steps, reached) in ways.iter().enumerate().skip(1).rev() {
        // `reached` begins with the lowest diagonal that so many steps lead to.
        let at = x + steps - y;
        let (from, begun) = comes_from(reached, at, steps, steps);
        while x > begun {
            (x, y) = (x - 1, y - 1);
            places.push((x, y));
        }
        if from < at {
            x -= 1;
        } else {
            y -= 1;
        }
    }
    // The first way of all takes nothing out and puts nothing in.
    places.extend((0..x).rev().map(|line| (line, line)));
    places.reverse();
    places
}
