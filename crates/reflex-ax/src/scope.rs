//! The front window of a tree read in part.
//!
//! One narrowing shared by every check that may judge a step on the front
//! window alone when cuts elsewhere leave the whole tree unknown: the
//! executor's step check, the planner's goal check and `reflex-trials
//! check`.

use reflex_types::AxTree;

/// The tree cut down to its front window: the application element, every
/// window as a node without children, and the front window (the one titled
/// as the tree's `window_title`, else the only window) with its subtree.
/// It is partial only when the walk left something out inside the front
/// window or at the application element itself. `None` when the front
/// window cannot be told, or the tree is partial without saying where.
pub fn front_window_view(tree: &AxTree) -> Option<AxTree> {
    if tree.partial && tree.cuts.is_empty() {
        return None;
    }
    let windows: Vec<usize> = tree
        .root
        .children
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == "Window")
        .map(|(i, _)| i)
        .collect();
    let front = match &tree.window_title {
        Some(t) => {
            let titled: Vec<usize> = windows
                .iter()
                .copied()
                .filter(|&i| tree.root.children[i].title.as_deref() == Some(t.as_str()))
                .collect();
            match titled.as_slice() {
                [one] => *one,
                _ => return None,
            }
        }
        None => match windows.as_slice() {
            [one] => *one,
            _ => return None,
        },
    };
    let mut root = tree.root.clone();
    let mut kept = Vec::new();
    let mut front_at = 0;
    for (i, child) in std::mem::take(&mut root.children).into_iter().enumerate() {
        if i == front {
            front_at = kept.len();
            kept.push(child);
        } else if child.role == "Window" {
            let mut shallow = child;
            shallow.children.clear();
            kept.push(shallow);
        }
    }
    root.children = kept;
    // Cuts inside the front window move with it; a cut at the application
    // element itself (a failed read of the focus or of the frontmost app)
    // stays. Every other cut is outside the question.
    let cuts: Vec<Vec<usize>> = tree
        .cuts
        .iter()
        .filter_map(|c| match c.split_first() {
            None => Some(Vec::new()),
            Some((&i, rest)) if i == front => {
                let mut v = vec![front_at];
                v.extend_from_slice(rest);
                Some(v)
            }
            Some(_) => None,
        })
        .collect();
    Some(AxTree {
        partial: !cuts.is_empty(),
        cuts,
        root,
        ..tree.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::AxNode;

    /// App > [Window "Notes" > TextArea, Window "Other" > Outline, MenuBar],
    /// cut at the menu bar.
    fn cut_outside_front() -> AxTree {
        let window = |title: &str, kid: &str| {
            let mut w = AxNode::new("Window");
            w.title = Some(title.into());
            w.children = vec![AxNode::new(kid)];
            w
        };
        let mut root = AxNode::new("Application");
        root.children = vec![
            window("Notes", "TextArea"),
            window("Other", "Outline"),
            AxNode::new("MenuBar"),
        ];
        AxTree {
            app: "notes".into(),
            captured_unix_ms: 0,
            partial: true,
            cuts: vec![vec![2]],
            pid: None,
            frontmost: true,
            window_title: Some("Notes".into()),
            root,
        }
    }

    #[test]
    fn the_view_keeps_the_front_window_whole_and_others_as_nodes() {
        let v = front_window_view(&cut_outside_front()).unwrap();
        assert!(!v.partial, "the menu bar's cut is out of scope");
        assert_eq!(v.root.children.len(), 2);
        assert_eq!(v.root.children[0].children.len(), 1);
        assert!(v.root.children[1].children.is_empty());
        let mut t = cut_outside_front();
        t.cuts.push(vec![0, 0]);
        assert_eq!(front_window_view(&t).unwrap().cuts, vec![vec![0, 0]]);
        let mut t = cut_outside_front();
        t.cuts.push(Vec::new());
        assert_eq!(front_window_view(&t).map(|v| v.partial), Some(true));
    }

    #[test]
    fn no_view_when_the_front_window_is_unclear() {
        let mut t = cut_outside_front();
        t.window_title = Some("Nope".into());
        assert!(front_window_view(&t).is_none());
        t.window_title = None;
        assert!(front_window_view(&t).is_none(), "two windows, no title");
        let mut t = cut_outside_front();
        t.cuts.clear();
        assert!(
            front_window_view(&t).is_none(),
            "partial without saying where"
        );
    }
}
