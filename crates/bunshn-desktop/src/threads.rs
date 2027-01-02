//! The threads of all computers. How they hang together is worked out once for each change: every
//! way to change them goes through `DerefMut`, which forgets it.

use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use bunshn_client::nav::{Nav, Shape};
use bunshn_protocol::{Project, Thread, ThreadId};

/// The main threads of the projects that keep only one, and the shape with these.
type Kept = Option<(Vec<ThreadId>, Rc<Shape>)>;

#[derive(Default)]
pub(crate) struct Threads {
    list: Vec<Thread>,
    /// With all threads, and without the orchestrator.
    shapes: RefCell<[Kept; 2]>,
}

/// The orchestrator's own thread.
pub(crate) fn orchestrates(t: &Thread) -> bool {
    t.projectless() && t.parent_id.is_none()
}

impl Threads {
    /// `off`: the orchestrator is switched off, and what it started stands on its own.
    pub fn nav(&self, projects: &[Project], off: bool) -> Nav<'_> {
        let ones = projects.iter().filter(|p| p.single_thread);
        let ones = ones.map(|p| &p.default_thread_id);
        let mut shapes = self.shapes.borrow_mut();
        let kept = &mut shapes[usize::from(off)];
        let shape = match kept {
            Some((of, shape)) if of.iter().eq(ones.clone()) => shape.clone(),
            _ => {
                let hides = |t: &Thread| off && orchestrates(t);
                let shape = Rc::new(Shape::new(&self.list, projects, hides));
                *kept = Some((ones.cloned().collect(), shape.clone()));
                shape
            }
        };
        Nav::with(&self.list, shape)
    }
}

impl Deref for Threads {
    type Target = Vec<Thread>;

    fn deref(&self) -> &Vec<Thread> {
        &self.list
    }
}

impl DerefMut for Threads {
    fn deref_mut(&mut self) -> &mut Vec<Thread> {
        *self.shapes.get_mut() = [None, None];
        &mut self.list
    }
}

impl From<Vec<Thread>> for Threads {
    fn from(list: Vec<Thread>) -> Self {
        Self {
            list,
            ..Self::default()
        }
    }
}

impl<'a> IntoIterator for &'a Threads {
    type Item = &'a Thread;
    type IntoIter = std::slice::Iter<'a, Thread>;

    fn into_iter(self) -> Self::IntoIter {
        self.list.iter()
    }
}

impl<'a> IntoIterator for &'a mut Threads {
    type Item = &'a mut Thread;
    type IntoIter = std::slice::IterMut<'a, Thread>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_client::nav::many;

    /// What is kept is what would be worked out anew, whatever changed.
    #[test]
    fn a_change_is_never_missed() {
        let says = |nav: Nav, all: &[Thread]| -> Vec<_> {
            let of = |t: &Thread| {
                let id = |t: &Thread| t.id.clone();
                let waiting: Vec<_> = nav.waiting(&t.id).into_iter().map(id).collect();
                (nav.main(&t.id).map(id), nav.stand(&t.id), waiting)
            };
            all.iter().map(of).collect()
        };
        for seed in 0..50 {
            let (all, mut projects) = many(seed);
            let mut threads = Threads::from(all);
            let check = |threads: &Threads, projects: &[Project]| {
                for off in [false, true, false] {
                    let hides = |t: &Thread| off && orchestrates(t);
                    let new = Rc::new(Shape::new(threads, projects, hides));
                    let new = says(Nav::with(threads, new), threads);
                    assert_eq!(says(threads.nav(projects, off), threads), new, "{seed}");
                }
            };
            check(&threads, &projects);
            threads[1].archived ^= true;
            check(&threads, &projects);
            for t in &mut threads {
                t.parent_id = t.parent_id.take().filter(|_| t.created_at % 2 == 0);
            }
            check(&threads, &projects);
            threads.pop();
            check(&threads, &projects);
            projects.iter_mut().for_each(|p| p.single_thread ^= true);
            check(&threads, &projects);
        }
    }
}
