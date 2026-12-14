//! Checks that hayro found every page of the page tree.

use std::collections::HashSet;

use hayro_syntax::Pdf;
use hayro_syntax::object::{Array, Dict, MaybeRef, Object};

use crate::PdfError;
use crate::form::{FieldTree, Limits, check_complete};

/// Walks the page tree as hayro does, but so that wrong offsets are noticed, and
/// compares the pages with hayro's. hayro passes over what it can't read, and one
/// page fewer would go unnoticed. Any difference in the pages or their order is
/// `Malformed`, and so is anything in the tree that can't be a page. Too much to
/// read is `TooComplex`. A reference to an object that can't be read at all is
/// passed over: hayro returns the same for it as for a missing one, which counts as
/// `null`. Without a readable page tree, the pages that hayro found in the file
/// aren't compared with anything.
pub(crate) fn check(pdf: &Pdf, limits: Limits) -> Result<(), PdfError> {
    let mut walk = Walk {
        pdf,
        tree: FieldTree::new(pdf, limits),
        has_lost: false,
    };
    walk.compare()?;
    if walk.has_lost {
        // hayro doesn't notice a wrong offset of an object stream when it looks up
        // an object in it, but does when it reads all objects. What was lost can
        // also have been found by a repair later in the walk. No limit counts this
        // reading, as when hayro searches the file for pages.
        pdf.objects().into_iter().for_each(drop);
        walk.compare()?;
    }
    Ok(())
}

struct Walk<'a> {
    pdf: &'a Pdf,
    tree: FieldTree<'a>,
    /// Whether something in the tree leads nowhere.
    has_lost: bool,
}

impl<'a> Walk<'a> {
    fn compare(&mut self) -> Result<(), PdfError> {
        let root = self.tree.dict(self.pdf.xref().root_id().into())?;
        let root = root.ok_or(PdfError::Malformed)?;
        // hayro doesn't open a file in which this isn't a reference.
        let id = root.get_ref("Pages").ok_or(PdfError::Malformed)?;
        let Some(Object::Dict(pages)) = self.tree.dict_or_other(id)? else {
            self.has_lost = true;
            return Ok(());
        };
        let Some(kids) = self.kids(&pages)? else {
            return Ok(());
        };
        let mut known = self.pdf.pages().iter().map(|page| page.raw());
        // hayro follows each reference once too.
        let mut seen = HashSet::from([id]);
        let mut stack = vec![kids.raw_iter()];
        while let Some(items) = stack.last_mut() {
            let Some(item) = items.next() else {
                stack.pop();
                continue;
            };
            let id = item.as_obj_ref();
            if id.is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            let Some(node) = self.kid(item)? else {
                continue;
            };
            if self.is_page(&node)? {
                // A page that is written in a list has the number of the object
                // around it.
                let is_same = known.next().is_some_and(|page| {
                    page.obj_id() == node.obj_id() && (id.is_some() || page.data() == node.data())
                });
                if !is_same {
                    return Err(PdfError::Malformed);
                }
            } else if let Some(kids) = self.kids(&node)? {
                stack.push(kids.raw_iter());
            }
        }
        match known.next() {
            Some(_) => Err(PdfError::Malformed),
            None => Ok(()),
        }
    }

    /// An item of the page tree, with `None` for `null` and for what can't be read.
    fn kid(&mut self, item: MaybeRef<Object<'a>>) -> Result<Option<Dict<'a>>, PdfError> {
        let object = match item.as_obj_ref() {
            Some(id) => self.tree.dict_or_other(id)?,
            None => self.tree.item(item)?,
        };
        self.has_lost |= object.is_none();
        match object {
            None | Some(Object::Null(_)) => Ok(None),
            Some(Object::Dict(dict)) => Ok(Some(dict)),
            Some(_) => Err(PdfError::Malformed),
        }
    }

    /// The entry of a node. A reference is looked up on its own: from the node, hayro
    /// takes a wrong offset that leads back to it for a cycle, and doesn't notice it.
    fn entry(&mut self, node: &Dict<'a>, key: &str) -> Result<Option<Object<'a>>, PdfError> {
        let Some(id) = node.get_ref(key) else {
            return self.tree.own(node, key);
        };
        let entry = self.tree.item(MaybeRef::Ref(id))?;
        self.has_lost |= entry.is_none();
        Ok(entry.filter(|entry| !matches!(entry, Object::Null(_))))
    }

    /// hayro takes everything without the type `Pages` as a page. One that has kids
    /// and isn't called a page is a node here, or those would be missing.
    fn is_page(&mut self, node: &Dict<'a>) -> Result<bool, PdfError> {
        Ok(match self.entry(node, "Type")? {
            Some(Object::Name(name)) if name.as_str() == "Pages" => false,
            Some(Object::Name(name)) if name.as_str() == "Page" => true,
            _ => self.entry(node, "Kids")?.is_none(),
        })
    }

    /// The pages and nodes below a node. A list that can't be read to its end is an
    /// error.
    fn kids(&mut self, node: &Dict<'a>) -> Result<Option<Array<'a>>, PdfError> {
        match self.entry(node, "Kids")? {
            None => Ok(None),
            Some(Object::Array(kids)) => {
                check_complete(&kids)?;
                Ok(Some(kids))
            }
            Some(_) => Err(PdfError::Malformed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common;

    #[test]
    fn large_page_tree_is_too_complex() {
        let pages = vec![common::Page::default(); 3];
        let pdf = Pdf::new(common::save_classic(common::document(&pages)));
        let pdf = pdf.expect("the file must open");
        let size = |dict: &Dict<'_>| dict.data().len();
        let pages: usize = pdf.pages().iter().map(|page| size(page.raw())).sum();
        let limits = |object_bytes| Limits {
            object_bytes,
            ..Default::default()
        };
        assert_eq!(check(&pdf, limits(pages)), Err(PdfError::TooComplex));
        assert_eq!(check(&pdf, limits(2 * pages)), Ok(()));
    }
}
