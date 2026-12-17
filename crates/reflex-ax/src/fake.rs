//! A fake accessibility tree for unit tests: elements in memory with
//! injectable failures, and parents recorded per thread.

use crate::walk::{Element, Read};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// A fake element: a tree in memory with injectable failures.
#[derive(Clone, Debug, Default)]
pub(crate) struct Fake {
    pub(crate) id: usize,
    pub(crate) role: &'static str,
    pub(crate) subrole: Option<&'static str>,
    pub(crate) title: Option<&'static str>,
    pub(crate) value: Option<&'static str>,
    pub(crate) children: Vec<Fake>,
    pub(crate) windows: Vec<Fake>,
    pub(crate) fail_read: bool,
    pub(crate) fail_children: bool,
    /// The title read fails.
    pub(crate) fail_attr: bool,
    /// The subrole read fails.
    pub(crate) fail_subrole: bool,
    pub(crate) fail_value: bool,
    pub(crate) fail_windows: bool,
    pub(crate) value_reads: Rc<Cell<usize>>,
    /// No identifier: elements alike in role and title cannot be told apart.
    pub(crate) anon: bool,
    /// Read as `AXEnabled = false`.
    pub(crate) disabled: bool,
    /// Read as `AXPosition` and `AXSize`.
    pub(crate) frame: Option<reflex_types::NodeFrame>,
}

thread_local! {
    /// Parent of each fake element by id, set by [`register`].
    static PARENTS: RefCell<HashMap<usize, Fake>> = RefCell::new(HashMap::new());
    /// Element reads on this thread.
    static READS: Cell<usize> = const { Cell::new(0) };
}

/// Element reads on this thread so far.
pub(crate) fn reads() -> usize {
    READS.with(Cell::get)
}

/// Records the parent of every element under `root` and returns it.
pub(crate) fn register(root: Fake) -> Fake {
    fn go(n: &Fake) {
        for c in n.children.iter().chain(&n.windows) {
            PARENTS.with(|p| p.borrow_mut().insert(c.id, n.clone()));
            go(c);
        }
    }
    PARENTS.with(|p| p.borrow_mut().clear());
    go(&root);
    root
}

impl Element for Fake {
    type Error = &'static str;

    fn read(&self) -> Result<Read<Self>, Self::Error> {
        READS.with(|r| r.set(r.get() + 1));
        if self.fail_read {
            return Err("timed out");
        }
        Ok(Read {
            role: Some(self.role.to_owned()),
            subrole: self
                .subrole
                .filter(|_| !self.fail_subrole)
                .map(str::to_owned),
            // A failed title read leaves the title unknown.
            title: self.title.filter(|_| !self.fail_attr).map(str::to_owned),
            description: None,
            identifier: (!self.anon).then(|| format!("e{}", self.id)),
            enabled: self.disabled.then_some(false),
            selected: None,
            frame: self.frame,
            children: if self.fail_children {
                Err("timed out".into())
            } else {
                Ok(self.children.clone())
            },
            failed: [
                (self.fail_attr, "AXTitle: timed out"),
                (self.fail_subrole, "AXSubrole: timed out"),
            ]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, f)| f.to_owned())
            .collect(),
        })
    }

    fn value(&self, _role: &str) -> Result<Option<String>, Self::Error> {
        self.value_reads.set(self.value_reads.get() + 1);
        assert_ne!(
            self.subrole,
            Some("AXSecureTextField"),
            "the value of a secure element was requested"
        );
        assert_ne!(self.role, "AXSecureTextField");
        if self.fail_value {
            return Err("timed out");
        }
        Ok(self.value.map(str::to_owned))
    }

    fn windows(&self) -> Result<Vec<Self>, Self::Error> {
        if self.fail_windows {
            Err("timed out")
        } else {
            Ok(self.windows.clone())
        }
    }

    fn parent(&self) -> Option<Self> {
        PARENTS.with(|p| p.borrow().get(&self.id).cloned())
    }

    fn same(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

pub(crate) fn el(id: usize, role: &'static str, children: Vec<Fake>) -> Fake {
    Fake {
        id,
        role,
        children,
        ..Default::default()
    }
}

/// The element with this id under `root`.
pub(crate) fn find(root: &Fake, id: usize) -> Fake {
    if root.id == id {
        return root.clone();
    }
    root.children
        .iter()
        .find_map(|c| Some(find(c, id)).filter(|f| f.id == id))
        .unwrap_or_default()
}
