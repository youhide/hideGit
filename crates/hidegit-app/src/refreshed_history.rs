//! History that is read again, while the one from before stays on screen.
//!
//! It is read a page at a time, and somebody can be fifty pages down. So a new reading is
//! kept beside the old one until it has come as far as they are, and takes its place then.

use std::collections::HashSet;

use hidegit_core::model::{Commit, ObjectId, Refs};

use crate::message::Page;
use crate::state::GraphView;

impl GraphView {
    /// Begins a new reading with its first page. Gives back the commits that are not needed
    /// any more.
    pub fn read_again(&mut self, first_page: Vec<Commit>, total: usize) -> Vec<Commit> {
        let latest = self
            .fresh
            .as_ref()
            .map_or(self.reading, |fresh| fresh.reading);
        let mut fresh = Self {
            reading: latest + 1,
            total,
            viewport_rows: self.viewport_rows,
            loading_more: first_page.len() < total,
            ..Self::default()
        };
        fresh.append(first_page);
        self.is_cut_short = false;
        self.fresh = Some(Box::new(fresh));
        self.take_over()
    }

    /// The one that pages are asked for: the new reading if there is one.
    pub fn read_now(&mut self) -> &mut Self {
        match self.fresh.is_some() {
            true => self.fresh.as_mut().expect("it was just looked at"),
            false => self,
        }
    }

    /// Whether all of `targets` are in it, and nothing of it is still to come. If it has as
    /// many commits as before then, they are the same ones.
    pub fn has_all(&self, targets: &HashSet<ObjectId>) -> bool {
        let is_whole = self.fresh.is_none() && !self.loading_more;
        is_whole && targets.is_subset(&self.known)
    }

    /// Whether it has to be read again although no reference moved: `total` is how many
    /// commits there are now, and `first` the newest of them. A commit that was amended while
    /// the references had been read and the history had not is in the one and not the other.
    pub fn needs_reading(&self, total: usize, first: &[Commit]) -> bool {
        let latest = self.fresh.as_deref().unwrap_or(self);
        let mut both = latest.commits.iter().zip(first);
        self.is_cut_short || latest.total != total || both.any(|(was, is)| was.id != is.id)
    }

    /// Writes the names of `refs` to the commits that they are at now, and takes them off
    /// all others.
    pub fn name_after(&mut self, refs: &Refs) {
        refs.name(&mut self.commits);
        if let Some(fresh) = &mut self.fresh {
            fresh.name_after(refs);
        }
    }

    /// Stays with what is there, because a page could not be read.
    pub fn give_up(&mut self) {
        self.fresh = None;
        (self.loading_more, self.is_asked) = (false, false);
        self.is_cut_short = true;
    }

    /// Takes in a page of the latest reading. One of a reading that was given up is left out,
    /// or commits would be missing and others there twice. `None` for such a one, and
    /// otherwise what is not needed any more.
    pub fn arrived(&mut self, page: Page) -> Option<Vec<Commit>> {
        let anchor = self.anchor();
        let view = self.read_now();
        if view.reading != page.reading {
            return None;
        }
        if page.is_other {
            self.give_up();
            return Some(Vec::new());
        }
        view.is_asked = false;
        view.loading_more = page.more;
        view.append(page.commits);
        // Scroll is anchored to a commit id, not a row index: rows shifting under the user is
        // how a background load loses someone's place.
        if self.fresh.is_none()
            && let Some(anchor) = anchor
        {
            self.restore_anchor(anchor);
        }
        Some(self.take_over())
    }

    /// Puts the new reading in the place of this one, once it has the rows that somebody is
    /// at, or nothing more to come.
    fn take_over(&mut self) -> Vec<Commit> {
        // Whoever is at the newest commit wants to go on being there.
        let anchor = self.anchor().filter(|_| self.scroll > 0.);
        let selected = self.commits.get(self.selected).map(|commit| commit.id);
        // The row at the top, and with it all that is on screen.
        let rows = [
            (anchor, self.first_visible(), self.viewport_rows),
            (selected, self.selected, 1),
        ];
        let Some(fresh) = &self.fresh else {
            return Vec::new();
        };
        // How far the rows are down when what is new came in above them.
        let more = fresh.total.saturating_sub(self.total);
        let is_past = |(id, row, below): (Option<ObjectId>, usize, usize)| {
            let Some(id) = id else {
                return true;
            };
            // If it is not there, how far down it could be. Further than that it is gone.
            let row = fresh.row_of(id).unwrap_or(row + more);
            row + below <= fresh.commits.len()
        };
        if !self.commits.is_empty() && fresh.loading_more && !rows.into_iter().all(is_past) {
            return Vec::new();
        }

        let fresh = self.fresh.take().expect("it was just looked at");
        let old = std::mem::replace(self, *fresh);
        self.viewport_rows = old.viewport_rows;
        self.scroll = old.scroll;
        self.selected = old.selected.min(self.commits.len().saturating_sub(1));
        match anchor.filter(|id| self.known.contains(id)) {
            Some(anchor) => self.restore_anchor(anchor),
            None => self.clamp_scroll(),
        }
        if let Some(row) = selected.and_then(|id| self.row_of(id)) {
            self.selected = row;
        }
        old.commits
    }

    pub fn row_of(&self, id: ObjectId) -> Option<usize> {
        // Asked first, because that is one look and the other may be a hundred thousand.
        let is_here = self.known.contains(&id);
        let mut all = self.commits.iter();
        is_here.then(|| all.position(|commit| commit.id == id))?
    }

    /// Whether everything was read, and `id` was not in it.
    pub fn lacks(&self, id: ObjectId) -> bool {
        let is_whole = self.fresh.is_none() && !self.loading_more && !self.is_cut_short;
        is_whole && !self.known.contains(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::commits;

    /// `count` commits, of which the first `there` were read.
    fn view(all: &[Commit], there: usize) -> GraphView {
        let mut view = GraphView {
            total: all.len(),
            viewport_rows: 10,
            loading_more: there < all.len(),
            ..GraphView::default()
        };
        view.append(all[..there].to_vec());
        view
    }

    fn page(view: &mut GraphView, all: &[Commit], size: usize) -> Page {
        let from = view.read_now().commits.len();
        let to = (from + size).min(all.len());
        Page {
            reading: view.read_now().reading,
            commits: all[from..to].to_vec(),
            more: to < all.len(),
            is_other: false,
        }
    }

    #[test]
    fn whoever_is_far_down_stays_there_until_the_new_history_has_come_so_far() {
        let all = commits(100);
        let mut view = view(&all[2..], 98);
        view.scroll = 60.25;
        view.selected = 65;
        let (at, on) = (view.anchor(), view.commits[65].id);

        // Two commits are new.
        assert!(view.read_again(all[..20].to_vec(), 100).is_empty());
        for _ in 0..2 {
            assert_eq!((view.anchor(), view.commits.len()), (at, 98));
            let next = page(&mut view, &all, 20);
            view.arrived(next).unwrap();
        }
        let next = page(&mut view, &all, 20);
        assert_eq!(view.arrived(next).unwrap().len(), 98, "the old ones");
        assert_eq!((view.anchor(), view.commits[view.selected].id), (at, on));
        assert_eq!(view.scroll, 62.25);
        assert_eq!((view.commits.len(), view.loading_more), (80, true));
        let next = page(&mut view, &all, 20);
        view.arrived(next).unwrap();
        assert_eq!((view.commits.len(), view.loading_more), (100, false));
        assert_eq!(view.anchor(), at);
    }

    #[test]
    fn whoever_is_at_the_top_sees_the_new_commit_at_once() {
        let all = commits(100);
        let mut view = view(&all[1..], 99);
        assert!(!view.read_again(all[..20].to_vec(), 100).is_empty());
        assert_eq!((view.scroll, view.commits[0].id), (0., all[0].id));
        assert_eq!(view.commits[view.selected].id, all[1].id);

        // The newest one was written again, and what was selected is no more.
        let mut other = all.clone();
        other[0] = commits(200)[150].clone();
        view.selected = 0;
        assert!(!view.read_again(other[..20].to_vec(), 100).is_empty());
        assert_eq!(view.commits[0].id, other[0].id);
    }

    #[test]
    fn a_page_that_cannot_be_read_is_read_the_next_time() {
        let all = commits(100);
        let mut view = view(&all, 100);
        view.scroll = 60.;
        assert!(!view.needs_reading(100, &all[..20]));
        let mut amended = all[..20].to_vec();
        amended[0] = commits(200)[150].clone();
        assert!(view.needs_reading(100, &amended));
        view.read_again(all[..20].to_vec(), 100);
        assert!(!view.needs_reading(100, &all[..20]), "it is under way");
        view.give_up();
        assert_eq!(view.commits.len(), 100, "what was there stays");
        assert!(view.needs_reading(100, &all[..20]) && !view.lacks(commits(200)[150].id));
    }

    #[test]
    fn a_page_of_a_reading_that_was_given_up_is_left_out() {
        let all = commits(100);
        let mut view = view(&all, 40);
        let late = page(&mut view, &all, 20);
        view.read_again(all[..20].to_vec(), 100);
        assert!(view.arrived(late).is_none());
        while view.read_now().loading_more {
            let next = page(&mut view, &all, 20);
            view.arrived(next).unwrap();
        }
        let ids: Vec<_> = view.commits.iter().map(|commit| commit.id).collect();
        assert_eq!(ids, all.iter().map(|commit| commit.id).collect::<Vec<_>>());
    }
}
