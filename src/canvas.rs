//! A container that places its children by fractions of its own size: the
//! cells of the month, and the hours of the week with the events on them.

use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, prelude::*};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub children: RefCell<Vec<(gtk::Widget, Place)>>,
        pub height: Cell<i32>,
        /// columns and rows of lines; none: no lines
        pub lines: Cell<(i32, i32)>,
        /// today's column and the part of the day that has passed
        pub now: Cell<Option<(i32, f64)>>,
        pub size: Cell<(i32, i32)>,
        pub resized: RefCell<Option<Box<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "SplashCalendarCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Canvas {
        fn dispose(&self) {
            for (w, _) in self.children.take() {
                w.unparent();
            }
        }
    }

    impl WidgetImpl for Canvas {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = if orientation == gtk::Orientation::Vertical { self.height.get() } else { 280 };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            for (child, p) in self.children.borrow().iter() {
                let at = |f: f64, size: i32| (f * size as f64).round() as i32;
                let (x, y) = (at(p.x, width), at(p.y, height));
                let w = (at(p.x + p.w, width) - x).max(child.measure(gtk::Orientation::Horizontal, -1).0);
                let h = (at(p.y + p.h, height) - y).max(child.measure(gtk::Orientation::Vertical, w).0);
                child.size_allocate(&gtk::Allocation::new(x, y, w, h), -1);
            }
            if self.size.replace((width, height)) != (width, height) {
                // not from within the layout
                let obj = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(o) = obj.upgrade() {
                        if let Some(f) = o.imp().resized.borrow().as_ref() {
                            f();
                        }
                    }
                });
            }
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let ink = obj.color();
            let line = gdk::RGBA::new(ink.red(), ink.green(), ink.blue(), 0.1);
            let (columns, rows) = self.lines.get();
            for i in 1..rows {
                s.append_color(&line, &graphene::Rect::new(0.0, (h * i as f32 / rows as f32).round(), w, 1.0));
            }
            for i in 1..columns {
                s.append_color(&line, &graphene::Rect::new((w * i as f32 / columns as f32).round(), 0.0, 1.0, h));
            }
            for (c, _) in self.children.borrow().iter() {
                obj.snapshot_child(c, s);
            }
            if let Some((column, part)) = self.now.get() {
                let red = gdk::RGBA::new(0.88, 0.11, 0.14, 1.0);
                let width = w / columns.max(1) as f32;
                s.append_color(&red, &graphene::Rect::new(width * column as f32, (h * part as f32).round() - 1.0, width, 2.0));
            }
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new(height: i32, columns: i32, rows: i32) -> Canvas {
        let c: Canvas = glib::Object::new();
        c.imp().height.set(height);
        c.imp().lines.set((columns, rows));
        c.set_hexpand(true);
        c.set_overflow(gtk::Overflow::Hidden);
        c
    }

    pub fn connect_resized(&self, f: impl Fn() + 'static) {
        self.imp().resized.replace(Some(Box::new(f)));
    }

    pub fn fill(&self, children: Vec<(gtk::Widget, Place)>) {
        for (c, _) in &children {
            c.set_parent(self);
        }
        for (w, _) in self.imp().children.replace(children) {
            w.unparent();
        }
        self.queue_allocate();
        self.queue_draw();
    }

    pub fn set_rows(&self, rows: i32) {
        self.imp().lines.set((self.imp().lines.get().0, rows));
    }

    pub fn set_now(&self, now: Option<(i32, f64)>) {
        if self.imp().now.replace(now) != now {
            self.queue_draw();
        }
    }
}

/// Side by side where they overlap: each span's column and the number of
/// columns of its group.
pub fn columns(spans: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|i| (spans[*i].0, -spans[*i].1));
    let mut out = vec![(0, 1); spans.len()];
    let mut group: Vec<usize> = Vec::new();
    // when each column is free again
    let mut free: Vec<i32> = Vec::new();
    for i in order {
        let (from, to) = spans[i];
        if free.iter().all(|f| *f <= from) {
            for g in group.drain(..) {
                out[g].1 = free.len() as i32;
            }
            free.clear();
        }
        let c = free.iter().position(|f| *f <= from).unwrap_or_else(|| {
            free.push(0);
            free.len() - 1
        });
        free[c] = to;
        out[i].0 = c as i32;
        group.push(i);
    }
    for g in group {
        out[g].1 = free.len() as i32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::columns;

    #[test]
    fn overlaps_go_side_by_side() {
        assert_eq!(columns(&[(9, 10), (10, 11)]), [(0, 1), (0, 1)]);
        assert_eq!(columns(&[(9, 11), (10, 12), (11, 13), (14, 15)]), [(0, 2), (1, 2), (0, 2), (0, 1)]);
        assert_eq!(columns(&[(9, 12), (9, 12), (9, 12)]), [(0, 3), (1, 3), (2, 3)]);
        assert!(columns(&[]).is_empty());
    }
}
