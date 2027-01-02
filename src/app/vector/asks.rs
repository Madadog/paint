//! What the option bar's buttons and the Delete key do to the shapes that
//! are picked.

use super::*;
use crate::app::Cmd;
use crate::vector::{Align, Combine};

/// What the buttons of the option bar ask for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Ask {
    Raise,
    Lower,
    Duplicate,
    Delete,
    /// Take the picked text up with the text tool.
    EditText,
    /// Set a text that runs along a path in straight lines again.
    OffPath,
    ToggleSmooth,
    DeleteNode,
    ToggleClosed,
    /// Run the picked path the other way.
    Reverse,
    /// Make shapes of the picked texts.
    Letters,
    /// Make shapes of the outlines of the picked ones.
    Outline,
    /// Make a shape of each line of the picked one.
    TakeApart,
    /// Make one shape of several.
    Combine(Combine),
    /// Join open paths end to end.
    JoinEnds,
    /// Cut a path at the picked node.
    CutHere,
    Align(Align),
    Group,
    Ungroup,
    /// Fill with a picture that repeats: what was copied, what is selected
    /// in the image, or a file.
    PatternCopied,
    PatternSelected,
    PatternFile,
    /// Paint with the gradient tool's gradient: outlines, or insides.
    Wash {
        line: bool,
    },
}

impl App {
    /// Do one of the things the option bar's buttons ask of the picked shape.
    pub(super) fn vector_ask(&mut self, ask: Ask) {
        let Some(p) = self.picked else { return };
        let Some(di) = self.doc_index(p.doc) else { return };
        let picks = self.picks();
        let several = picks.len() > 1;
        let d = &mut self.docs[di].doc;
        let id = p.object;
        match ask {
            Ask::Raise | Ask::Lower => {
                let up = ask == Ask::Raise;
                let label = match (up, several) {
                    (true, false) => "Raise shape",
                    (true, true) => "Raise shapes",
                    (false, false) => "Lower shape",
                    (false, true) => "Lower shapes",
                };
                d.edit_vector(p.layer, label, |v| {
                    v.reorder_all(&picks, up);
                });
            }
            Ask::Combine(how) => {
                let mut made = Err("");
                // Several of them, or of the lines of one.
                d.edit_vector(p.layer, how.name(), |v| made = v.combine(&picks, how));
                match made {
                    Ok(id) => self.pick_all(p.doc, p.layer, vec![id]),
                    Err(why) => self.notify(why),
                }
            }
            Ask::JoinEnds => {
                let mut made = Err("");
                d.edit_vector(p.layer, if several { "Join paths" } else { "Close path" }, |v| made = v.join_ends(&picks));
                match made {
                    Ok(id) => self.pick_all(p.doc, p.layer, vec![id]),
                    Err(why) => self.notify(why),
                }
            }
            Ask::CutHere => {
                let Some(i) = p.node else { return };
                let mut parts = None;
                d.edit_vector(p.layer, "Cut path", |v| parts = v.cut(id, i));
                match parts {
                    Some(ids) => self.picked = ids.last().map(|object| Picked { object: *object, node: Some(0), ..p }),
                    None => self.notify("The path ends here: there is nothing to cut."),
                }
            }
            Ask::Align(how) => {
                let size = vec2(d.state.width as f32, d.state.height as f32);
                d.edit_vector(p.layer, "Line up shapes", |v| v.align(&picks, how, size));
            }
            Ask::PatternCopied => self.pattern_from_copied(),
            Ask::PatternSelected => self.pattern_from_selection(),
            Ask::PatternFile => {
                self.dialogs.effects.awaits = None;
                self.cmds.push(Cmd::PatternFile);
            }
            Ask::Group => {
                d.edit_vector(p.layer, "Group shapes", |v| v.group(&picks));
            }
            Ask::Ungroup => {
                d.edit_vector(p.layer, "Ungroup shapes", |v| v.ungroup(&picks));
            }
            Ask::Wash { line } => self.wash_picked(line),
            Ask::Letters => {
                let mut made = Vec::new();
                d.edit_vector(p.layer, "Make shapes of text", |v| {
                    let before: Vec<u64> = v.objects.iter().map(|o| o.id).collect();
                    *v = v.with_letters_as_shapes(Some(&picks));
                    made = v.objects.iter().map(|o| o.id).filter(|id| picks.contains(id) || !before.contains(id)).collect();
                });
                self.pick_all(p.doc, p.layer, made);
            }
            Ask::Outline => {
                let mut made = Err("");
                d.edit_vector(p.layer, "Make shape of outline", |v| made = v.outlines_to_shapes(&picks));
                match made {
                    Ok(ids) => self.pick_all(p.doc, p.layer, ids),
                    Err(why) => self.notify(why),
                }
            }
            Ask::TakeApart => {
                let mut parts = Vec::new();
                d.edit_vector(p.layer, "Take apart", |v| parts = v.take_apart(id));
                self.pick_all(p.doc, p.layer, parts);
            }
            Ask::Duplicate => {
                let mut copies = Vec::new();
                d.edit_vector(p.layer, if several { "Duplicate shapes" } else { "Duplicate shape" }, |v| {
                    copies = v.duplicate_all(&picks);
                    // A little aside, so that they can be seen to be there:
                    // further along its path, for a text whose path stays.
                    v.apply(&copies, &Affine::translate(vec2(12.0, 12.0)));
                    for copy in &copies {
                        let stays = v.get(*copy).and_then(|o| v.host(o)).is_some_and(|(host, ..)| !copies.contains(&host.id));
                        if let Some(along) = v.get_mut(*copy).filter(|_| stays).and_then(Object::text_mut).and_then(|t| t.along.as_mut()) {
                            along.offset += 24.0;
                        }
                    }
                });
                if !copies.is_empty() {
                    self.pick_all(p.doc, p.layer, copies);
                }
            }
            Ask::Delete => {
                d.edit_vector(p.layer, if several { "Delete shapes" } else { "Delete shape" }, |v| {
                    for id in picks {
                        v.remove(id);
                    }
                });
                self.picked = None;
            }
            Ask::EditText => {
                self.tools.tool = Tool::Text;
                self.text_edit(di, p.layer, id);
            }
            Ask::OffPath => {
                d.edit_vector(p.layer, "Take text off path", |v| {
                    // It is set down where it started on the path.
                    let start = v.get(id).and_then(|o| v.rail(o)).and_then(|(rail, matrix, offset)| Some(matrix.apply(rail.at(offset)?.0)));
                    if let Some(o) = v.get_mut(id) {
                        if let Some(start) = start {
                            o.matrix = o.matrix.then(&Affine::translate((start - o.matrix.apply(Vec2::ZERO)).round()));
                        }
                        if let Some(text) = o.text_mut() {
                            text.along = None;
                        }
                    }
                });
            }
            Ask::DeleteNode => {
                let Some(i) = p.node else { return };
                // A path of two nodes cannot lose one and be a path: it goes whole.
                let mut whole = false;
                d.edit_vector(p.layer, "Delete node", |v| {
                    whole = !v.get_mut(id).and_then(Object::path_mut).is_some_and(|path| path.remove(i));
                    if whole {
                        v.remove(id);
                    }
                });
                self.picked = (!whole).then_some(Picked { node: None, ..p });
            }
            Ask::ToggleSmooth => {
                let Some(i) = p.node else { return };
                let smooth = d.vector_of(p.layer).and_then(|v| v.get(id)?.path()?.nodes.get(i).map(|n| n.is_corner())).unwrap_or(false);
                d.edit_vector(p.layer, if smooth { "Smooth node" } else { "Corner node" }, |v| {
                    if let Some(path) = v.get_mut(id).and_then(Object::path_mut).filter(|path| i < path.nodes.len()) {
                        path.toggle_smooth(i);
                    }
                });
            }
            Ask::ToggleClosed => {
                let closed = d.vector_of(p.layer).and_then(|v| Some(v.get(id)?.path()?.closed)).unwrap_or(false);
                d.edit_vector(p.layer, if closed { "Open path" } else { "Close path" }, |v| {
                    if let Some(path) = v.get_mut(id).and_then(Object::path_mut) {
                        path.closed = !closed;
                    }
                });
            }
            Ask::Reverse => {
                d.edit_vector(p.layer, "Reverse path", |v| {
                    v.reverse(id);
                });
                // The nodes are numbered from the other end now.
                self.picked = Some(Picked { node: None, ..p });
            }
        }
    }
}
