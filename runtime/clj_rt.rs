// ---------------------------------------------------------------------------
// clj2rust runtime. This file is embedded verbatim at the top of every
// generated program, so it must not refer to anything outside itself.
// Functions named c_*, str_* and math_* are the callable core library; the
// transpiler discovers them by scanning this file (see build.rs).
// ---------------------------------------------------------------------------

use std::borrow::Cow;
use std::cmp::Ordering;
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc as Rc, LazyLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

// Values are shared between threads (futures, agents, pmap), so reference
// counts are atomic (Rc is Arc) and mutable cells are locks with RefCell's
// borrow/borrow_mut API. A panic that unwinds through a lock (a thrown
// value) does not poison it.
pub struct RefCell<T: ?Sized>(RwLock<T>);

impl<T> RefCell<T> {
    pub const fn new(v: T) -> Self {
        RefCell(RwLock::new(v))
    }

    pub fn replace(&self, v: T) -> T {
        std::mem::replace(&mut *self.borrow_mut(), v)
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut().unwrap_or_else(|e| e.into_inner())
    }
}

impl<T: ?Sized> RefCell<T> {
    pub fn borrow(&self) -> RwLockReadGuard<'_, T> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn borrow_mut(&self) -> RwLockWriteGuard<'_, T> {
        self.0.write().unwrap_or_else(|e| e.into_inner())
    }
}

// A process-wide table, used like a thread_local (`X.with(|t| ...)`).
pub struct Global<T>(LazyLock<RefCell<T>>);

impl<T> Global<T> {
    pub const fn new(init: fn() -> RefCell<T>) -> Self {
        Global(LazyLock::new(init))
    }

    pub fn with<R>(&self, f: impl FnOnce(&RefCell<T>) -> R) -> R {
        f(&self.0)
    }
}

// A var defined with def: a root value shared by all threads, and per-thread
// bindings from `binding`, which futures inherit.
pub struct Var(LazyLock<RefCell<V>>);

static ACTIVE_BINDINGS: AtomicUsize = AtomicUsize::new(0);

type BindingFrames = Vec<(usize, Rc<RefCell<V>>)>;

thread_local! {
    static BINDINGS: std::cell::RefCell<BindingFrames> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Var {
    pub const fn new(init: fn() -> RefCell<V>) -> Self {
        Var(LazyLock::new(init))
    }

    fn key(&self) -> usize {
        self as *const Var as usize
    }

    pub fn with<R>(&self, f: impl FnOnce(&RefCell<V>) -> R) -> R {
        if ACTIVE_BINDINGS.load(AtomicOrdering::Relaxed) > 0 {
            let key = self.key();
            let bound = BINDINGS.with(|b| b.borrow().iter().rev().find(|(k, _)| *k == key).map(|(_, c)| c.clone()));
            if let Some(cell) = bound {
                return f(&cell);
            }
        }
        f(&self.0)
    }

    pub fn push_binding(&self, v: V) {
        ACTIVE_BINDINGS.fetch_add(1, AtomicOrdering::Relaxed);
        BINDINGS.with(|b| b.borrow_mut().push((self.key(), Rc::new(RefCell::new(v)))));
    }

    pub fn pop_binding(&self) {
        BINDINGS.with(|b| b.borrow_mut().pop());
        ACTIVE_BINDINGS.fetch_sub(1, AtomicOrdering::Relaxed);
    }
}

fn binding_frames() -> BindingFrames {
    BINDINGS.with(|b| b.borrow().clone())
}

fn install_binding_frames(frames: BindingFrames) {
    ACTIVE_BINDINGS.fetch_add(frames.len(), AtomicOrdering::Relaxed);
    BINDINGS.with(|b| *b.borrow_mut() = frames);
}

fn drop_binding_frames() {
    let n = BINDINGS.with(|b| std::mem::take(&mut *b.borrow_mut()).len());
    ACTIVE_BINDINGS.fetch_sub(n, AtomicOrdering::Relaxed);
}

#[derive(Clone)]
pub enum V {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Ratio(i64, i64),
    Char(char),
    Str(Rc<str>),
    Kw(Rc<str>),
    Sym(Rc<str>),
    Vector(Rc<Vec<V>>),
    List(Rc<Vec<V>>),
    Map(Rc<PMap>),
    Set(Rc<PSet>),
    Fn(Rc<dyn Fn(&[V]) -> V + Send + Sync>),
    Atom(Rc<RefCell<V>>),
    Lazy(Rc<LazySeq>),
    Obj(Rc<Obj>),
    Channel(Rc<AsyncChannel>),
    Ref(Rc<StmRef>),
}

// A lazy sequence: an unrealized step or its cached result, where a step is
// None (empty) or Some((first, rest)).
pub struct LazySeq {
    state: RefCell<LazyState>,
}

// Dropping a long realized seq unlinks it iteratively; dropping each cell
// recursively would overflow the stack.
impl Drop for LazySeq {
    fn drop(&mut self) {
        let take = |st: &mut LazyState| match std::mem::replace(st, LazyState::Done(None)) {
            LazyState::Done(Some((_, rest))) => Some(rest),
            _ => None,
        };
        let Some(mut next) = take(self.state.get_mut()) else { return };
        while let V::Lazy(rc) = next {
            match Rc::try_unwrap(rc) {
                Ok(mut cell) => match take(cell.state.get_mut()) {
                    Some(rest) => next = rest,
                    None => return,
                },
                Err(_) => return,
            }
        }
    }
}

enum LazyState {
    Pending(Box<dyn FnOnce() -> Option<(V, V)> + Send + Sync>),
    // Being realized by the thread with this id.
    Realizing(std::thread::ThreadId),
    Done(Option<(V, V)>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum ObjKind {
    Record,
    Type,
    Reify,
    Exception,
    Protocol,
    Reduced,
    Delay,
    // The unrealized tail of an `apply` argument list (see c_apply).
    Spread,
    Regex,
    // A deftype instance: each field value is held in an atom cell, so
    // methods can set! fields.
    Deftype,
    // A future or promise (class "Future" or "Promise").
    Future,
    Agent,
    Eduction,
}

// Records, deftypes, reify instances, exceptions and other tagged values.
// `fields` is an ordered map; `basis` lists a record's declared fields;
// `methods` holds a reify's own protocol methods.
pub struct Obj {
    pub kind: ObjKind,
    pub class: Rc<str>,
    pub fields: Rc<Vec<(V, V)>>,
    pub basis: Rc<Vec<V>>,
    pub methods: Rc<Vec<(Rc<str>, V)>>,
}

// ---- persistent maps and sets ---------------------------------------------
// A map is a hash array mapped trie (HAMT) from key to slot number, plus a
// persistent vector of slots holding the entries in insertion order (so maps
// print in the order keys were added). Lookups follow the trie; assoc and
// dissoc copy one path in each structure, so they are O(log32 n) and leave
// the original map intact. Dissoc leaves an empty slot; maps are compacted
// when more than half of their slots are empty.

// Hash consistent with `eq`: equal numbers, and sequential collections with
// equal elements, hash alike.
pub fn hash_key(v: &V) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match v {
        V::Nil => 0u8.hash(&mut h),
        V::Bool(b) => (1u8, *b).hash(&mut h),
        V::Int(i) => (2u8, *i).hash(&mut h),
        V::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 9.0e18 {
                (2u8, *f as i64).hash(&mut h)
            } else {
                (3u8, f.to_bits()).hash(&mut h)
            }
        }
        V::Ratio(p, q) => (17u8, *p, *q).hash(&mut h),
        V::Char(c) => (4u8, *c).hash(&mut h),
        V::Str(x) => (5u8, &**x).hash(&mut h),
        V::Kw(x) => (6u8, &**x).hash(&mut h),
        V::Sym(x) => (7u8, &**x).hash(&mut h),
        V::Vector(xs) | V::List(xs) => {
            8u8.hash(&mut h);
            for x in xs.iter() {
                hash_key(x).hash(&mut h);
            }
        }
        V::Lazy(_) => {
            8u8.hash(&mut h);
            for x in items(v).iter() {
                hash_key(x).hash(&mut h);
            }
        }
        V::Map(m) => (9u8, unordered_hash(m.iter())).hash(&mut h),
        V::Set(xs) => (10u8, xs.iter().fold(0u64, |acc, x| acc.wrapping_add(hash_key(x)))).hash(&mut h),
        V::Fn(f) => (11u8, Rc::as_ptr(f) as *const u8 as usize).hash(&mut h),
        V::Atom(a) => (12u8, Rc::as_ptr(a) as usize).hash(&mut h),
        V::Channel(ch) => (15u8, Rc::as_ptr(ch) as usize).hash(&mut h),
        V::Ref(r) => (16u8, Rc::as_ptr(r) as usize).hash(&mut h),
        V::Obj(o) => match o.kind {
            ObjKind::Record => (13u8, &*o.class, unordered_hash(o.fields.iter())).hash(&mut h),
            _ => (14u8, Rc::as_ptr(o) as usize).hash(&mut h),
        },
    }
    h.finish()
}

fn unordered_hash<'a>(entries: impl Iterator<Item = &'a (V, V)>) -> u64 {
    entries.fold(0u64, |acc, (k, v)| {
        acc.wrapping_add(hash_key(k).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ hash_key(v))
    })
}

#[derive(Clone)]
enum PNode<T> {
    Leaf(Rc<Vec<T>>),
    Inner(Rc<Vec<PNode<T>>>),
}

// A persistent vector: a 32-way trie of leaves, indexed by position.
#[derive(Clone)]
struct PVec<T> {
    len: usize,
    shift: u32,
    root: PNode<T>,
}

impl<T: Clone> PVec<T> {
    fn new() -> Self {
        PVec { len: 0, shift: 0, root: PNode::Leaf(Rc::new(Vec::new())) }
    }

    fn get(&self, i: usize) -> &T {
        let mut node = &self.root;
        let mut shift = self.shift;
        loop {
            match node {
                PNode::Leaf(xs) => return &xs[i & 31],
                PNode::Inner(cs) => {
                    node = &cs[(i >> shift) & 31];
                    shift -= 5;
                }
            }
        }
    }

    fn set(&self, i: usize, x: T) -> Self {
        fn go<T: Clone>(node: &PNode<T>, shift: u32, i: usize, x: T) -> PNode<T> {
            match node {
                PNode::Leaf(xs) => {
                    let mut v = (**xs).clone();
                    v[i & 31] = x;
                    PNode::Leaf(Rc::new(v))
                }
                PNode::Inner(cs) => {
                    let mut v = (**cs).clone();
                    let j = (i >> shift) & 31;
                    v[j] = go(&cs[j], shift - 5, i, x);
                    PNode::Inner(Rc::new(v))
                }
            }
        }
        PVec { len: self.len, shift: self.shift, root: go(&self.root, self.shift, i, x) }
    }

    fn push(&self, x: T) -> Self {
        fn path<T: Clone>(shift: u32, x: T) -> PNode<T> {
            if shift == 0 {
                PNode::Leaf(Rc::new(vec![x]))
            } else {
                PNode::Inner(Rc::new(vec![path(shift - 5, x)]))
            }
        }
        fn go<T: Clone>(node: &PNode<T>, shift: u32, i: usize, x: T) -> PNode<T> {
            match node {
                PNode::Leaf(xs) => {
                    let mut v = (**xs).clone();
                    v.push(x);
                    PNode::Leaf(Rc::new(v))
                }
                PNode::Inner(cs) => {
                    let mut v = (**cs).clone();
                    let j = (i >> shift) & 31;
                    if j < v.len() {
                        v[j] = go(&cs[j], shift - 5, i, x);
                    } else {
                        v.push(path(shift - 5, x));
                    }
                    PNode::Inner(Rc::new(v))
                }
            }
        }
        if self.len == 1usize << (self.shift + 5) {
            let root = PNode::Inner(Rc::new(vec![self.root.clone(), path(self.shift, x)]));
            return PVec { len: self.len + 1, shift: self.shift + 5, root };
        }
        PVec { len: self.len + 1, shift: self.shift, root: go(&self.root, self.shift, self.len, x) }
    }

    fn iter(&self) -> impl Iterator<Item = &T> + '_ {
        fn leaves<'a, T>(node: &'a PNode<T>, out: &mut Vec<&'a [T]>) {
            match node {
                PNode::Leaf(xs) => out.push(&xs[..]),
                PNode::Inner(cs) => cs.iter().for_each(|c| leaves(c, out)),
            }
        }
        let mut out = Vec::new();
        leaves(&self.root, &mut out);
        out.into_iter().flat_map(|leaf| leaf.iter())
    }
}

#[derive(Clone)]
enum HNode {
    Empty,
    Bitmap(u32, Rc<Vec<HSlot>>),
    Collision(u64, Rc<Vec<(V, usize)>>),
}

#[derive(Clone)]
enum HSlot {
    Entry(u64, V, usize),
    Node(HNode),
}

fn hbit(hash: u64, shift: u32) -> u32 {
    1u32 << ((hash >> shift) & 31)
}

fn hfind(node: &HNode, hash: u64, shift: u32, key: &V) -> Option<usize> {
    match node {
        HNode::Empty => None,
        HNode::Bitmap(bm, slots) => {
            let bit = hbit(hash, shift);
            if bm & bit == 0 {
                return None;
            }
            match &slots[(bm & (bit - 1)).count_ones() as usize] {
                HSlot::Entry(h, k, id) => (*h == hash && eq(k, key)).then_some(*id),
                HSlot::Node(n) => hfind(n, hash, shift + 5, key),
            }
        }
        HNode::Collision(h, es) => {
            if *h != hash {
                return None;
            }
            es.iter().find(|(k, _)| eq(k, key)).map(|(_, id)| *id)
        }
    }
}

// Two entries that share a slot at `shift`, as a sub-trie.
fn hmerge(h1: u64, k1: V, id1: usize, h2: u64, k2: V, id2: usize, shift: u32) -> HNode {
    if h1 == h2 || shift >= 64 {
        return HNode::Collision(h1, Rc::new(vec![(k1, id1), (k2, id2)]));
    }
    let (b1, b2) = (hbit(h1, shift), hbit(h2, shift));
    if b1 == b2 {
        let sub = hmerge(h1, k1, id1, h2, k2, id2, shift + 5);
        return HNode::Bitmap(b1, Rc::new(vec![HSlot::Node(sub)]));
    }
    let (e1, e2) = (HSlot::Entry(h1, k1, id1), HSlot::Entry(h2, k2, id2));
    let slots = if b1 < b2 { vec![e1, e2] } else { vec![e2, e1] };
    HNode::Bitmap(b1 | b2, Rc::new(slots))
}

// Inserts a key that is not in the trie.
fn hinsert(node: &HNode, hash: u64, shift: u32, key: V, id: usize) -> HNode {
    match node {
        HNode::Empty => HNode::Bitmap(hbit(hash, shift), Rc::new(vec![HSlot::Entry(hash, key, id)])),
        HNode::Bitmap(bm, slots) => {
            let bit = hbit(hash, shift);
            let idx = (bm & (bit - 1)).count_ones() as usize;
            let mut v = (**slots).clone();
            if bm & bit == 0 {
                v.insert(idx, HSlot::Entry(hash, key, id));
                return HNode::Bitmap(bm | bit, Rc::new(v));
            }
            v[idx] = match &slots[idx] {
                HSlot::Entry(h2, k2, id2) => HSlot::Node(hmerge(*h2, k2.clone(), *id2, hash, key, id, shift + 5)),
                HSlot::Node(n) => HSlot::Node(hinsert(n, hash, shift + 5, key, id)),
            };
            HNode::Bitmap(*bm, Rc::new(v))
        }
        HNode::Collision(h, es) => {
            if *h == hash {
                let mut v = (**es).clone();
                v.push((key, id));
                return HNode::Collision(*h, Rc::new(v));
            }
            let wrapped = HNode::Bitmap(hbit(*h, shift), Rc::new(vec![HSlot::Node(node.clone())]));
            hinsert(&wrapped, hash, shift, key, id)
        }
    }
}

// Removes a key that is in the trie.
fn hremove(node: &HNode, hash: u64, shift: u32, key: &V) -> HNode {
    match node {
        HNode::Empty => HNode::Empty,
        HNode::Bitmap(bm, slots) => {
            let bit = hbit(hash, shift);
            if bm & bit == 0 {
                return node.clone();
            }
            let idx = (bm & (bit - 1)).count_ones() as usize;
            let mut v = (**slots).clone();
            let child = match &slots[idx] {
                HSlot::Entry(..) => HNode::Empty,
                HSlot::Node(n) => hremove(n, hash, shift + 5, key),
            };
            if let HNode::Empty = child {
                v.remove(idx);
                if v.is_empty() {
                    return HNode::Empty;
                }
                return HNode::Bitmap(bm & !bit, Rc::new(v));
            }
            v[idx] = HSlot::Node(child);
            HNode::Bitmap(*bm, Rc::new(v))
        }
        HNode::Collision(h, es) => {
            let v: Vec<(V, usize)> = es.iter().filter(|(k, _)| !eq(k, key)).cloned().collect();
            if v.is_empty() { HNode::Empty } else { HNode::Collision(*h, Rc::new(v)) }
        }
    }
}

#[derive(Clone)]
pub struct PMap {
    index: HNode,
    slots: PVec<Option<(V, V)>>,
    count: usize,
    // A sorted map keeps its slots in key order: None for an ordinary map,
    // Some(Nil) for `compare`, or Some(f) for a comparator function.
    order: Option<Rc<V>>,
}

// Compares with a sorted collection's ordering. A comparator may return a
// number or, like a predicate such as `<`, a boolean.
fn order_cmp(order: &V, a: &V, b: &V) -> Ordering {
    match order {
        V::Nil => compare(a, b),
        f => match call(f, &[a.clone(), b.clone()]) {
            V::Bool(true) => Ordering::Less,
            V::Bool(false) => {
                if truthy(&call(f, &[b.clone(), a.clone()])) { Ordering::Greater } else { Ordering::Equal }
            }
            n => num(&n).partial_cmp(&0.0).unwrap_or(Ordering::Equal),
        },
    }
}

impl PMap {
    pub fn new() -> Self {
        PMap { index: HNode::Empty, slots: PVec::new(), count: 0, order: None }
    }

    pub fn sorted(order: V) -> Self {
        PMap { order: Some(Rc::new(order)), ..PMap::new() }
    }

    pub fn order(&self) -> Option<&V> {
        self.order.as_deref()
    }

    // An empty map with the same ordering.
    pub fn empty(&self) -> PMap {
        PMap { order: self.order.clone(), ..PMap::new() }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn slot_of(&self, k: &V) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        hfind(&self.index, hash_key(k), 0, k)
    }

    pub fn get_entry(&self, k: &V) -> Option<&(V, V)> {
        self.slot_of(k).and_then(|i| self.slots.get(i).as_ref())
    }

    pub fn get(&self, k: &V) -> Option<&V> {
        self.get_entry(k).map(|(_, v)| v)
    }

    pub fn contains_key(&self, k: &V) -> bool {
        self.slot_of(k).is_some()
    }

    // A new key goes last (or at its sorted place); an existing key keeps its
    // place and its key object.
    pub fn assoc(&self, k: V, v: V) -> PMap {
        let h = hash_key(&k);
        match hfind(&self.index, h, 0, &k) {
            Some(i) => {
                let key = self.slots.get(i).as_ref().map_or(k, |(k0, _)| k0.clone());
                PMap { slots: self.slots.set(i, Some((key, v))), index: self.index.clone(), ..self.clone() }
            }
            None => {
                if let Some(order) = &self.order {
                    let last = self.iter().last();
                    if last.is_some_and(|(lk, _)| order_cmp(order, lk, &k) != Ordering::Less) {
                        let mut pairs: Vec<(V, V)> = self.iter().cloned().collect();
                        let at = pairs.partition_point(|(pk, _)| order_cmp(order, pk, &k) == Ordering::Less);
                        pairs.insert(at, (k, v));
                        return PMap::build(pairs, self.order.clone());
                    }
                }
                let id = self.slots.len;
                PMap {
                    index: hinsert(&self.index, h, 0, k.clone(), id),
                    slots: self.slots.push(Some((k, v))),
                    count: self.count + 1,
                    order: self.order.clone(),
                }
            }
        }
    }

    pub fn dissoc(&self, k: &V) -> PMap {
        let h = hash_key(k);
        let Some(i) = hfind(&self.index, h, 0, k) else { return self.clone() };
        let m = PMap {
            index: hremove(&self.index, h, 0, k),
            slots: self.slots.set(i, None),
            count: self.count - 1,
            order: self.order.clone(),
        };
        if m.slots.len > 32 && m.count * 2 < m.slots.len {
            return PMap::build(m.iter().cloned().collect(), m.order.clone());
        }
        m
    }

    pub fn iter(&self) -> impl Iterator<Item = &(V, V)> + '_ {
        self.slots.iter().filter_map(|s| s.as_ref())
    }

    pub fn keys(&self) -> impl Iterator<Item = &V> + '_ {
        self.iter().map(|(k, _)| k)
    }

    // Distinct keys already in their final order.
    fn build(pairs: Vec<(V, V)>, order: Option<Rc<V>>) -> PMap {
        let mut m = pairs.into_iter().fold(PMap::new(), |m, (k, v)| m.assoc(k, v));
        m.order = order;
        m
    }

    // Later pairs win; a key keeps the position of its first occurrence.
    pub fn from_pairs(xs: Vec<(V, V)>) -> PMap {
        xs.into_iter().fold(PMap::new(), |m, (k, v)| m.assoc(k, v))
    }

    // A sorted map of the pairs (later pairs win).
    pub fn sorted_from_pairs(order: V, xs: Vec<(V, V)>) -> PMap {
        let m = PMap::from_pairs(xs);
        let mut pairs: Vec<(V, V)> = m.iter().cloned().collect();
        pairs.sort_by(|p, q| order_cmp(&order, &p.0, &q.0));
        PMap::build(pairs, Some(Rc::new(order)))
    }
}

#[derive(Clone)]
pub struct PSet(PMap);

impl PSet {
    pub fn new() -> Self {
        PSet(PMap::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    // The stored element equal to x.
    pub fn get(&self, x: &V) -> Option<&V> {
        self.0.get_entry(x).map(|(k, _)| k)
    }

    pub fn contains(&self, x: &V) -> bool {
        self.0.contains_key(x)
    }

    pub fn conj(&self, x: V) -> PSet {
        if self.contains(&x) { self.clone() } else { PSet(self.0.assoc(x, V::Nil)) }
    }

    pub fn disj(&self, x: &V) -> PSet {
        PSet(self.0.dissoc(x))
    }

    pub fn iter(&self) -> impl Iterator<Item = &V> + '_ {
        self.0.keys()
    }

    pub fn from_vec(xs: Vec<V>) -> PSet {
        xs.into_iter().fold(PSet::new(), |s, x| s.conj(x))
    }

    pub fn sorted_from_vec(order: V, xs: Vec<V>) -> PSet {
        PSet(PMap::sorted_from_pairs(order, xs.into_iter().map(|x| (x, V::Nil)).collect()))
    }

    pub fn empty(&self) -> PSet {
        PSet(self.0.empty())
    }

    pub fn order(&self) -> Option<&V> {
        self.0.order()
    }
}

pub fn map_from_pairs(xs: Vec<(V, V)>) -> V {
    V::Map(Rc::new(PMap::from_pairs(xs)))
}

pub fn set_from_vec(xs: Vec<V>) -> V {
    V::Set(Rc::new(PSet::from_vec(xs)))
}

// ---- exceptions -----------------------------------------------------------
// A thrown value is parked in CUR_EX and unwinds with a unit marker, because
// panic payloads must be Send and V is not.

pub struct CljThrow;

thread_local! {
    static CUR_EX: RefCell<Option<V>> = RefCell::new(None);
    static CLJ_SOURCE_STACK: RefCell<Vec<CljSourceFrame>> = const { RefCell::new(Vec::new()) };
    static CLJ_THROW_SOURCE: RefCell<Vec<CljSourceFrame>> = const { RefCell::new(Vec::new()) };
}

type CljSourceFrame = (&'static str, &'static str, usize, usize);

pub struct CljSourceGuard;

impl Drop for CljSourceGuard {
    fn drop(&mut self) {
        CLJ_SOURCE_STACK.with(|stack| { stack.borrow_mut().pop(); });
    }
}

pub fn clj_source(file: &'static str, namespace: &'static str, line: usize, column: usize) -> CljSourceGuard {
    CLJ_SOURCE_STACK.with(|stack| stack.borrow_mut().push((file, namespace, line, column)));
    CljSourceGuard
}

fn clj_print_source(frames: &[CljSourceFrame]) {
    for (file, namespace, line, column) in frames.iter().rev().take(32) {
        eprintln!("  at {namespace} ({file}:{line}:{column})");
    }
}

pub fn throw_val(v: V) -> ! {
    CLJ_SOURCE_STACK.with(|stack| CLJ_THROW_SOURCE.with(|trace| trace.borrow_mut().clone_from(&stack.borrow())));
    CUR_EX.with(|c| *c.borrow_mut() = Some(v));
    panic::panic_any(CljThrow)
}

fn take_ex() -> V {
    CUR_EX.with(|c| c.borrow_mut().take()).unwrap_or(V::Nil)
}

fn fail(msg: &str) -> ! {
    throw_val(V::Str(Rc::from(msg)))
}

thread_local! {
    static TRY_RECUR: RefCell<Option<Vec<V>>> = RefCell::new(None);
}

// `recur` inside a `try` body parks its arguments here; the code after the
// `try` takes them and continues the loop.
pub fn set_try_recur(args: Vec<V>) {
    TRY_RECUR.with(|r| *r.borrow_mut() = Some(args));
}

pub fn take_try_recur() -> Option<Vec<V>> {
    TRY_RECUR.with(|r| r.borrow_mut().take())
}

pub fn catch_clj<F: FnOnce() -> V>(f: F) -> Result<V, V> {
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Ok(v),
        Err(p) => {
            if p.is::<CljThrow>() {
                Err(take_ex())
            } else {
                panic::resume_unwind(p)
            }
        }
    }
}

// ---- constructors ---------------------------------------------------------

pub fn s(x: &str) -> V {
    V::Str(Rc::from(x))
}

pub fn kw(x: &str) -> V {
    V::Kw(Rc::from(x))
}

pub fn sym(x: &str) -> V {
    V::Sym(Rc::from(x))
}

pub fn vecv(xs: Vec<V>) -> V {
    V::Vector(Rc::new(xs))
}

pub fn listv(xs: Vec<V>) -> V {
    V::List(Rc::new(xs))
}

pub fn setv(xs: Vec<V>) -> V {
    set_from_vec(xs)
}

// Flat key/value list, later keys win.
pub fn mapv(xs: Vec<V>) -> V {
    let mut m = PMap::new();
    let mut it = xs.into_iter();
    while let Some(k) = it.next() {
        let v = it.next().unwrap_or_else(|| fail("No value supplied for key"));
        m = m.assoc(k, v);
    }
    V::Map(Rc::new(m))
}

pub fn fnv<F: Fn(&[V]) -> V + Send + Sync + 'static>(f: F) -> V {
    V::Fn(Rc::new(f))
}

// A runtime function used as a value: it realizes an `apply` spread tail
// before running, since only compiled variadic arities understand one.
pub fn fnb(f: fn(&[V]) -> V) -> V {
    V::Fn(Rc::new(move |a: &[V]| match a.last() {
        Some(V::Obj(o)) if o.kind == ObjKind::Spread => f(&spread_args(a)),
        _ => f(a),
    }))
}

// ---- predicates and conversions -------------------------------------------

pub fn truthy(v: &V) -> bool {
    !matches!(v, V::Nil | V::Bool(false))
}

pub fn eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Nil, V::Nil) => true,
        (V::Bool(x), V::Bool(y)) => x == y,
        (V::Int(x), V::Int(y)) => x == y,
        (V::Ratio(p, q), V::Ratio(r, s)) => (p, q) == (r, s),
        (V::Int(_), V::Float(_)) | (V::Float(_), V::Int(_)) | (V::Float(_), V::Float(_)) => {
            num(a) == num(b)
        }
        (V::Char(x), V::Char(y)) => x == y,
        (V::Str(x), V::Str(y)) => x == y,
        (V::Kw(x), V::Kw(y)) => x == y,
        (V::Sym(x), V::Sym(y)) => x == y,
        (V::Vector(x), V::Vector(y))
        | (V::List(x), V::List(y))
        | (V::Vector(x), V::List(y))
        | (V::List(x), V::Vector(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| eq(p, q))
        }
        (V::Set(x), V::Set(y)) => x.len() == y.len() && x.iter().all(|p| y.contains(p)),
        (V::Map(x), V::Map(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|v2| eq(v, v2)))
        }
        (V::Fn(x), V::Fn(y)) => Rc::ptr_eq(x, y),
        (V::Atom(x), V::Atom(y)) => Rc::ptr_eq(x, y),
        (V::Channel(x), V::Channel(y)) => Rc::ptr_eq(x, y),
        (V::Ref(x), V::Ref(y)) => Rc::ptr_eq(x, y),
        (V::Lazy(_), V::Lazy(_) | V::Vector(_) | V::List(_))
        | (V::Vector(_) | V::List(_), V::Lazy(_)) => {
            let (x, y) = (realize(a), realize(b));
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| eq(p, q))
        }
        (V::Obj(x), V::Obj(y)) => {
            Rc::ptr_eq(x, y)
                || x.kind == ObjKind::Record
                    && y.kind == ObjKind::Record
                    && x.class == y.class
                    && x.fields.len() == y.fields.len()
                    && x.fields.iter().all(|(k, v)| {
                        y.fields.iter().any(|(k2, v2)| eq(k, k2) && eq(v, v2))
                    })
        }
        _ => false,
    }
}

pub fn num(v: &V) -> f64 {
    match v {
        V::Int(i) => *i as f64,
        V::Float(f) => *f,
        V::Ratio(p, q) => *p as f64 / *q as f64,
        _ => fail("Not a number"),
    }
}

fn to_i64(v: &V) -> i64 {
    match v {
        V::Int(i) => *i,
        V::Float(f) => *f as i64,
        V::Ratio(p, q) => *p / *q,
        _ => fail("Not an integer"),
    }
}

// Seq view: borrowed for vectors/lists/sets, materialized otherwise.
fn seq_cow(v: &V) -> Cow<'_, [V]> {
    match v {
        V::Nil => Cow::Owned(Vec::new()),
        V::Vector(x) | V::List(x) => Cow::Borrowed(&x[..]),
        V::Set(x) => Cow::Owned(x.iter().cloned().collect()),
        V::Map(m) => Cow::Owned(
            m.iter()
                .map(|(k, v)| vecv(vec![k.clone(), v.clone()]))
                .collect(),
        ),
        V::Str(s) => Cow::Owned(s.chars().map(V::Char).collect()),
        V::Lazy(_) => Cow::Owned(realize(v)),
        V::Obj(o) if o.kind == ObjKind::Eduction => Cow::Owned(realize(&eduction_sequence(o))),
        V::Obj(o) if o.kind == ObjKind::Record => Cow::Owned(
            o.fields
                .iter()
                .map(|(k, v)| vecv(vec![k.clone(), v.clone()]))
                .collect(),
        ),
        V::Atom(c) => Cow::Owned(items(&c.borrow())),
        _ => fail("Don't know how to create ISeq from value"),
    }
}

pub fn items(v: &V) -> Vec<V> {
    seq_cow(v).into_owned()
}

// Clojure's `rest` on a slice: nil when nothing is left (destructuring).
pub fn rest_seq(xs: &[V]) -> V {
    match xs.last() {
        None => V::Nil,
        Some(V::Obj(o)) if o.kind == ObjKind::Spread => {
            let tail = obj_field(o, "tail");
            let head = xs[..xs.len() - 1].to_vec();
            if head.is_empty() {
                tail
            } else {
                lazy_concat(vec![tail], 0, listv(head))
            }
        }
        Some(_) => listv(xs.to_vec()),
    }
}

// The argument list of a call, with an `apply` spread tail realized.
pub fn spread_args(xs: &[V]) -> Vec<V> {
    match xs.last() {
        Some(V::Obj(o)) if o.kind == ObjKind::Spread => {
            let mut out = xs[..xs.len() - 1].to_vec();
            out.extend(realize(&obj_field(o, "tail")));
            out
        }
        _ => xs.to_vec(),
    }
}

// Used by vector destructuring: nth, or nil when out of range.
pub fn nth_nil(v: &V, i: usize) -> V {
    let xs = seq_cow(v);
    xs.get(i).cloned().unwrap_or(V::Nil)
}

// Used by vector destructuring: the rest of a seq from index i, or nil.
pub fn drop_seq(v: &V, i: usize) -> V {
    let xs = seq_cow(v);
    rest_seq(if i < xs.len() { &xs[i..] } else { &[] })
}

// ---- printing -------------------------------------------------------------

pub fn pr(v: &V, readably: bool) -> String {
    match v {
        V::Nil => "nil".to_string(),
        V::Bool(b) => b.to_string(),
        V::Int(i) => i.to_string(),
        V::Float(f) => format!("{:?}", f),
        V::Ratio(p, q) => format!("{p}/{q}"),
        V::Char(c) => {
            if readably {
                format!("\\{}", c)
            } else {
                c.to_string()
            }
        }
        V::Str(s) => {
            if readably {
                let mut out = String::from("\"");
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        '\r' => out.push_str("\\r"),
                        _ => out.push(c),
                    }
                }
                out.push('"');
                out
            } else {
                s.to_string()
            }
        }
        V::Kw(k) => format!(":{}", k),
        V::Sym(k) => k.to_string(),
        // Elements of a collection always print readably (strings quoted).
        V::Vector(xs) => format!("[{}]", join_pr(xs, true, " ")),
        V::List(xs) => format!("({})", join_pr(xs, true, " ")),
        V::Set(xs) => format!("#{{{}}}", xs.iter().map(|x| pr(x, true)).collect::<Vec<_>>().join(" ")),
        V::Map(m) => {
            let parts: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{} {}", pr(k, true), pr(v, true)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        V::Fn(_) => "#object[fn]".to_string(),
        V::Atom(a) => format!("#atom[{}]", pr(&a.borrow(), readably)),
        V::Lazy(_) => format!("({})", join_pr(&items(v), true, " ")),
        V::Obj(o) => pr_obj(o, readably),
        V::Channel(_) => "#object[channel]".to_string(),
        V::Ref(_) => "#object[Ref]".to_string(),
    }
}

fn join_pr(xs: &[V], readably: bool, sep: &str) -> String {
    xs.iter()
        .map(|x| pr(x, readably))
        .collect::<Vec<_>>()
        .join(sep)
}

// `str` / print form: strings unquoted, nil empty.
pub fn disp(v: &V) -> String {
    match v {
        V::Nil => String::new(),
        _ => pr(v, false),
    }
}

// ---- invoking values as functions -----------------------------------------

pub fn call(f: &V, args: &[V]) -> V {
    match f {
        V::Fn(g) => (&**g)(args),
        // `(:k m)` and `(:k m default)` look the keyword up in their first
        // argument.
        V::Kw(_) => match args.first() {
            Some(m) => {
                let mut all = vec![m.clone(), f.clone()];
                if let Some(d) = args.get(1) {
                    all.push(d.clone());
                }
                c_get(&all)
            }
            None => V::Nil,
        },
        // `(m k)` / `(v i)`, with an optional default, look the argument up
        // in the collection.
        V::Map(_) | V::Vector(_) => match args.first() {
            Some(k) => {
                let mut all = vec![f.clone(), k.clone()];
                if let Some(d) = args.get(1) {
                    all.push(d.clone());
                }
                c_get(&all)
            }
            None => V::Nil,
        },
        V::Set(_) => get_in(f, &args[0]).unwrap_or_else(|| args.get(1).cloned().unwrap_or(V::Nil)),
        _ => fail("Value is not callable"),
    }
}

// ---- arithmetic -----------------------------------------------------------

/// Constructs a reduced ratio with a positive denominator. Wide
/// intermediates allow cancellation before checking the stored range.
pub fn ratio(p: i128, q: i128) -> V {
    if q == 0 {
        fail("Divide by zero")
    }
    let (mut a, mut b) = (p.unsigned_abs(), q.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let p = p / a as i128;
    let q = q / a as i128;
    let (p, q) = if q < 0 { (-p, -q) } else { (p, q) };
    let (Ok(p), Ok(q)) = (i64::try_from(p), i64::try_from(q)) else {
        fail("exact ratio exceeds the 64-bit range")
    };
    if q == 1 { V::Int(p) } else { V::Ratio(p, q) }
}

fn exact_parts(value: &V) -> Option<(i128, i128)> {
    match value {
        V::Int(p) => Some((i128::from(*p), 1)),
        V::Ratio(p, q) => Some((i128::from(*p), i128::from(*q))),
        _ => None,
    }
}

fn arith(a: &V, b: &V, op: char) -> V {
    match (a, b) {
        (V::Int(x), V::Int(y)) => V::Int(match op {
            '+' => x.wrapping_add(*y),
            '-' => x.wrapping_sub(*y),
            _ => x.wrapping_mul(*y),
        }),
        (V::Ratio(..), V::Int(_) | V::Ratio(..)) | (V::Int(_), V::Ratio(..)) => {
            let (p, q) = exact_parts(a).unwrap();
            let (r, s) = exact_parts(b).unwrap();
            match op {
                '+' => ratio(p * s + r * q, q * s),
                '-' => ratio(p * s - r * q, q * s),
                _ => ratio(p * r, q * s),
            }
        }
        _ => {
            let x = num(a);
            let y = num(b);
            V::Float(match op {
                '+' => x + y,
                '-' => x - y,
                _ => x * y,
            })
        }
    }
}

pub fn c__PL(a: &[V]) -> V {
    a.iter().fold(V::Int(0), |acc, x| arith(&acc, x, '+'))
}

pub fn c__(a: &[V]) -> V {
    if a.len() == 1 {
        return arith(&V::Int(0), &a[0], '-');
    }
    a[1..].iter().fold(a[0].clone(), |acc, x| arith(&acc, x, '-'))
}

pub fn c__ST(a: &[V]) -> V {
    a.iter().fold(V::Int(1), |acc, x| arith(&acc, x, '*'))
}

pub fn c__SL(a: &[V]) -> V {
    let div = |x: &V, y: &V| -> V {
        if let (Some((p, q)), Some((r, s))) = (exact_parts(x), exact_parts(y)) {
            ratio(p * s, q * r)
        } else {
            V::Float(num(x) / num(y))
        }
    };
    if a.len() == 1 {
        return div(&V::Int(1), &a[0]);
    }
    a[1..].iter().fold(a[0].clone(), |acc, x| div(&acc, x))
}

pub fn c_inc(a: &[V]) -> V {
    arith(&a[0], &V::Int(1), '+')
}

pub fn c_dec(a: &[V]) -> V {
    arith(&a[0], &V::Int(1), '-')
}

fn exact_quotient(a: &[V]) -> Option<(i128, i128, i128)> {
    let (p, q) = exact_parts(&a[0])?;
    let (r, s) = exact_parts(&a[1])?;
    if r == 0 {
        fail("Divide by zero")
    }
    Some((p * s, q * r, q * s))
}

pub fn c_quot(a: &[V]) -> V {
    if let Some((p, q, _)) = exact_quotient(a) {
        return ratio(p / q, 1);
    }
    let q = to_i64(&a[1]);
    if q == 0 { fail("Divide by zero") }
    V::Int(to_i64(&a[0]) / q)
}

pub fn c_rem(a: &[V]) -> V {
    if let Some((p, q, denominator)) = exact_quotient(a) {
        return ratio(p % q, denominator);
    }
    let q = to_i64(&a[1]);
    if q == 0 { fail("Divide by zero") }
    V::Int(to_i64(&a[0]) % q)
}

pub fn c_mod(a: &[V]) -> V {
    if let Some((p, q, denominator)) = exact_quotient(a) {
        return ratio((p % q).rem_euclid(q), denominator);
    }
    let q = to_i64(&a[1]);
    if q == 0 { fail("Divide by zero") }
    V::Int(to_i64(&a[0]).rem_euclid(q))
}

pub fn c_abs(a: &[V]) -> V {
    match &a[0] {
        V::Int(i) => V::Int(i.abs()),
        V::Ratio(p, q) => ratio(i128::from(*p).abs(), i128::from(*q)),
        v => V::Float(num(v).abs()),
    }
}

fn pick(a: &[V], want: Ordering) -> V {
    let mut best = a[0].clone();
    for x in &a[1..] {
        if compare(x, &best) == want {
            best = x.clone();
        }
    }
    best
}

pub fn c_max(a: &[V]) -> V {
    pick(a, Ordering::Greater)
}

pub fn c_min(a: &[V]) -> V {
    pick(a, Ordering::Less)
}

pub fn c_zero_Q(a: &[V]) -> V {
    V::Bool(num(&a[0]) == 0.0)
}

pub fn c_pos_Q(a: &[V]) -> V {
    V::Bool(num(&a[0]) > 0.0)
}

pub fn c_neg_Q(a: &[V]) -> V {
    V::Bool(num(&a[0]) < 0.0)
}

pub fn c_even_Q(a: &[V]) -> V {
    V::Bool(to_i64(&a[0]) % 2 == 0)
}

pub fn c_odd_Q(a: &[V]) -> V {
    V::Bool(to_i64(&a[0]) % 2 != 0)
}

// ---- comparison -----------------------------------------------------------

fn compare(a: &V, b: &V) -> Ordering {
    match (a, b) {
        (V::Str(x), V::Str(y)) => x.cmp(y),
        (V::Kw(x), V::Kw(y)) | (V::Sym(x), V::Sym(y)) => x.cmp(y),
        (V::Char(x), V::Char(y)) => x.cmp(y),
        _ => {
            if let (Some((p, q)), Some((r, s))) = (exact_parts(a), exact_parts(b)) {
                (p * s).cmp(&(r * q))
            } else {
                num(a).partial_cmp(&num(b)).unwrap_or(Ordering::Equal)
            }
        }
    }
}

pub fn c__EQ(a: &[V]) -> V {
    V::Bool(a.windows(2).all(|w| eq(&w[0], &w[1])))
}

pub fn c_not_EQ(a: &[V]) -> V {
    V::Bool(!truthy(&c__EQ(a)))
}

fn chain(a: &[V], ok: fn(Ordering) -> bool) -> V {
    V::Bool(a.windows(2).all(|w| ok(compare(&w[0], &w[1]))))
}

pub fn c__LT(a: &[V]) -> V {
    chain(a, |o| o == Ordering::Less)
}

pub fn c__GT(a: &[V]) -> V {
    chain(a, |o| o == Ordering::Greater)
}

pub fn c__LT_EQ(a: &[V]) -> V {
    chain(a, |o| o != Ordering::Greater)
}

pub fn c__GT_EQ(a: &[V]) -> V {
    chain(a, |o| o != Ordering::Less)
}

pub fn c_not(a: &[V]) -> V {
    V::Bool(!truthy(&a[0]))
}

pub fn c_boolean(a: &[V]) -> V {
    V::Bool(truthy(&a[0]))
}

// ---- type predicates ------------------------------------------------------

pub fn c_nil_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Nil))
}

pub fn c_some_Q(a: &[V]) -> V {
    V::Bool(!matches!(a[0], V::Nil))
}

pub fn c_true_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Bool(true)))
}

pub fn c_false_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Bool(false)))
}

pub fn c_number_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(_) | V::Float(_) | V::Ratio(..)))
}

pub fn c_ratio_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Ratio(..)))
}

pub fn c_numerator(a: &[V]) -> V {
    match a[0] {
        V::Ratio(p, _) => V::Int(p),
        _ => fail("numerator expects a ratio"),
    }
}

pub fn c_denominator(a: &[V]) -> V {
    match a[0] {
        V::Ratio(_, q) => V::Int(q),
        _ => fail("denominator expects a ratio"),
    }
}

pub fn c_integer_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(_)))
}

pub fn c_string_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Str(_)))
}

pub fn c_keyword_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Kw(_)))
}

pub fn c_symbol_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Sym(_)))
}

pub fn c_map_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Map(_)) || is_record(&a[0]))
}

pub fn c_vector_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Vector(_)))
}

pub fn c_list_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::List(_)))
}

pub fn c_set_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Set(_)))
}

pub fn c_coll_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Vector(_) | V::List(_) | V::Set(_) | V::Map(_) | V::Lazy(_)) || is_record(&a[0]))
}

pub fn c_seq_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::List(_) | V::Lazy(_)))
}

pub fn c_fn_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Fn(_)))
}

pub fn c_empty_Q(a: &[V]) -> V {
    if is_lazy(&a[0]) {
        return V::Bool(seq_step(&a[0]).is_none());
    }
    V::Bool(seq_cow(&a[0]).is_empty())
}

// ---- printing functions ---------------------------------------------------

pub fn c_str(a: &[V]) -> V {
    V::Str(Rc::from(a.iter().map(disp).collect::<String>()))
}

fn print_joined(a: &[V], readably: bool) -> String {
    a.iter()
        .map(|x| if readably { pr(x, true) } else { disp(x) })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn c_print(a: &[V]) -> V {
    print!("{}", print_joined(a, false));
    V::Nil
}

pub fn c_println(a: &[V]) -> V {
    println!("{}", print_joined(a, false));
    V::Nil
}

pub fn c_pr_str(a: &[V]) -> V {
    s(&print_joined(a, true))
}

pub fn c_prn(a: &[V]) -> V {
    println!("{}", print_joined(a, true));
    V::Nil
}

pub fn c_identity(a: &[V]) -> V {
    a[0].clone()
}

// ---- keywords and names ---------------------------------------------------

// (keyword name) and (keyword ns name)
pub fn c_keyword(a: &[V]) -> V {
    if a.len() > 1 {
        return match &a[0] {
            V::Nil => c_keyword(&a[1..]),
            ns => kw(&format!("{}/{}", disp(ns), disp(&a[1]))),
        };
    }
    match &a[0] {
        V::Str(x) | V::Sym(x) | V::Kw(x) => V::Kw(x.clone()),
        V::Nil => V::Nil,
        _ => fail("keyword expects a string or symbol"),
    }
}

// (symbol name) and (symbol ns name)
pub fn c_symbol(a: &[V]) -> V {
    if a.len() > 1 {
        return match &a[0] {
            V::Nil => c_symbol(&a[1..]),
            ns => sym(&format!("{}/{}", disp(ns), disp(&a[1]))),
        };
    }
    match &a[0] {
        V::Str(x) | V::Sym(x) | V::Kw(x) => V::Sym(x.clone()),
        _ => fail("symbol expects a string"),
    }
}

pub fn c_name(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) | V::Sym(x) | V::Kw(x) => {
            let t = x.rsplit('/').next().unwrap_or("");
            s(t)
        }
        _ => fail("name expects a string, symbol or keyword"),
    }
}

// ---- collections ----------------------------------------------------------

pub fn c_vector(a: &[V]) -> V {
    vecv(a.to_vec())
}

pub fn c_vec(a: &[V]) -> V {
    vecv(items(&a[0]))
}

pub fn c_list(a: &[V]) -> V {
    listv(a.to_vec())
}

pub fn c_hash_map(a: &[V]) -> V {
    mapv(a.to_vec())
}

pub fn c_hash_set(a: &[V]) -> V {
    setv(a.to_vec())
}

pub fn c_set(a: &[V]) -> V {
    setv(items(&a[0]))
}

pub fn c_cons(a: &[V]) -> V {
    if is_lazy(&a[1]) {
        return cons_cell(a[0].clone(), a[1].clone());
    }
    let mut xs = vec![a[0].clone()];
    xs.extend(items(&a[1]));
    listv(xs)
}

fn get_in(m: &V, k: &V) -> Option<V> {
    match m {
        V::Map(m) => m.get(k).cloned(),
        V::Vector(xs) | V::List(xs) => match k {
            V::Int(i) if *i >= 0 && (*i as usize) < xs.len() => Some(xs[*i as usize].clone()),
            _ => None,
        },
        V::Set(xs) => xs.get(k).cloned(),
        V::Obj(o) if matches!(o.kind, ObjKind::Record | ObjKind::Type) => {
            o.fields.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone())
        }
        V::Obj(o) if o.kind == ObjKind::Deftype => o.fields.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| match v {
            V::Atom(c) => c.borrow().clone(),
            other => other.clone(),
        }),
        V::Atom(c) if matches!(&*c.borrow(), V::Map(_) | V::Vector(_) | V::Set(_)) => {
            get_in(&c.borrow(), k)
        }
        V::Str(st) => match k {
            V::Int(i) if *i >= 0 => st.chars().nth(*i as usize).map(V::Char),
            _ => None,
        },
        _ => None,
    }
}

pub fn c_get(a: &[V]) -> V {
    match get_in(&a[0], &a[1]) {
        Some(v) => v,
        None => a.get(2).cloned().unwrap_or(V::Nil),
    }
}

pub fn c_get_in(a: &[V]) -> V {
    let mut cur = a[0].clone();
    for k in items(&a[1]) {
        match get_in(&cur, &k) {
            Some(v) => cur = v,
            None => return a.get(2).cloned().unwrap_or(V::Nil),
        }
    }
    cur
}

pub fn c_contains_Q(a: &[V]) -> V {
    V::Bool(match &a[0] {
        V::Vector(xs) => matches!(a[1], V::Int(i) if i >= 0 && (i as usize) < xs.len()),
        _ => get_in(&a[0], &a[1]).is_some(),
    })
}

fn map_put(m: &V, k: V, v: V) -> V {
    if let V::Obj(o) = m {
        if o.kind == ObjKind::Record {
            let mut xs = (*o.fields).clone();
            match xs.iter().position(|(kk, _)| eq(kk, &k)) {
                Some(i) => xs[i].1 = v,
                None => xs.push((k, v)),
            }
            return with_fields(o, xs);
        }
    }
    match m {
        V::Map(x) => V::Map(Rc::new(x.assoc(k, v))),
        V::Nil => V::Map(Rc::new(PMap::new().assoc(k, v))),
        _ => fail("assoc expects a map"),
    }
}

pub fn c_assoc(a: &[V]) -> V {
    let mut cur = a[0].clone();
    let mut i = 1;
    while i < a.len() {
        let k = a[i].clone();
        let v = a.get(i + 1).cloned().unwrap_or_else(|| fail("assoc expects key/value pairs"));
        cur = match &cur {
            V::Vector(xs) => {
                let idx = to_i64(&k) as usize;
                let mut ys = (**xs).clone();
                if idx < ys.len() {
                    ys[idx] = v;
                } else if idx == ys.len() {
                    ys.push(v);
                } else {
                    fail("Index out of bounds");
                }
                vecv(ys)
            }
            _ => map_put(&cur, k, v),
        };
        i += 2;
    }
    cur
}

pub fn c_dissoc(a: &[V]) -> V {
    match &a[0] {
        V::Map(m) => V::Map(Rc::new(a[1..].iter().fold((**m).clone(), |m, k| m.dissoc(k)))),
        // Removing a declared field turns a record into a plain map.
        V::Obj(o) if o.kind == ObjKind::Record => {
            let ys: Vec<(V, V)> = o
                .fields
                .iter()
                .filter(|(k, _)| !a[1..].iter().any(|x| eq(k, x)))
                .cloned()
                .collect();
            if a[1..].iter().any(|x| o.basis.iter().any(|b| eq(b, x))) {
                map_from_pairs(ys)
            } else {
                with_fields(o, ys)
            }
        }
        other => other.clone(),
    }
}

pub fn c_disj(a: &[V]) -> V {
    match &a[0] {
        V::Set(xs) => V::Set(Rc::new(a[1..].iter().fold((**xs).clone(), |s, x| s.disj(x)))),
        other => other.clone(),
    }
}

pub fn c_conj(a: &[V]) -> V {
    let mut cur = a[0].clone();
    for x in &a[1..] {
        cur = match &cur {
            V::Vector(xs) => {
                let mut ys = (**xs).clone();
                ys.push(x.clone());
                vecv(ys)
            }
            V::List(xs) => {
                let mut ys = vec![x.clone()];
                ys.extend(xs.iter().cloned());
                listv(ys)
            }
            V::Set(xs) => {
                if xs.contains(x) { cur.clone() } else { V::Set(Rc::new(xs.conj(x.clone()))) }
            }
            V::Map(_) => {
                let kv = items(x);
                map_put(&cur, kv[0].clone(), kv[1].clone())
            }
            V::Nil => listv(vec![x.clone()]),
            V::Lazy(_) => cons_cell(x.clone(), cur.clone()),
            V::Obj(o) if o.kind == ObjKind::Record => {
                let kv = items(x);
                map_put(&cur, kv[0].clone(), kv[1].clone())
            }
            V::Atom(c) => {
                let new = c_conj(&[c.borrow().clone(), x.clone()]);
                *c.borrow_mut() = new;
                cur.clone()
            }
            _ => fail("conj expects a collection"),
        };
    }
    cur
}

pub fn c_into(a: &[V]) -> V {
    match a {
        [] => vecv(Vec::new()),
        [to] => to.clone(),
        [to, from] => reduce_from(&fnv(c_conj), to.clone(), from),
        [to, xform, from] => c_transduce(&[xform.clone(), c_completing(&[fnv(c_conj)]), to.clone(), from.clone()]),
        _ => fail("into expects a target, optional xform and source"),
    }
}

pub fn c_count(a: &[V]) -> V {
    V::Int(match &a[0] {
        V::Str(st) => st.chars().count(),
        other => seq_cow(other).len(),
    } as i64)
}

pub fn c_first(a: &[V]) -> V {
    if is_lazy(&a[0]) {
        return seq_step(&a[0]).map_or(V::Nil, |(x, _)| x);
    }
    seq_cow(&a[0]).first().cloned().unwrap_or(V::Nil)
}

pub fn c_second(a: &[V]) -> V {
    if is_lazy(&a[0]) {
        return c_first(&[c_rest(a)]);
    }
    seq_cow(&a[0]).get(1).cloned().unwrap_or(V::Nil)
}

pub fn c_last(a: &[V]) -> V {
    seq_cow(&a[0]).last().cloned().unwrap_or(V::Nil)
}

pub fn c_rest(a: &[V]) -> V {
    if is_lazy(&a[0]) {
        return seq_step(&a[0]).map_or(listv(Vec::new()), |(_, r)| r);
    }
    let xs = seq_cow(&a[0]);
    listv(if xs.is_empty() { Vec::new() } else { xs[1..].to_vec() })
}

pub fn c_next(a: &[V]) -> V {
    if is_lazy(&a[0]) {
        return c_seq(&[c_rest(a)]);
    }
    let xs = seq_cow(&a[0]);
    if xs.len() <= 1 {
        V::Nil
    } else {
        listv(xs[1..].to_vec())
    }
}

pub fn c_nth(a: &[V]) -> V {
    let i = to_i64(&a[1]);
    if is_lazy(&a[0]) {
        let mut cur = a[0].clone();
        let mut n = i;
        while let Some((x, rest)) = seq_step(&cur) {
            if n == 0 {
                return x;
            }
            n -= 1;
            cur = rest;
        }
        return a.get(2).cloned().unwrap_or_else(|| fail("Index out of bounds"));
    }
    let xs = seq_cow(&a[0]);
    if i >= 0 && (i as usize) < xs.len() {
        xs[i as usize].clone()
    } else if let Some(d) = a.get(2) {
        d.clone()
    } else {
        fail("Index out of bounds")
    }
}

pub fn c_seq(a: &[V]) -> V {
    if let V::Obj(o) = &a[0] {
        if o.kind == ObjKind::Eduction {
            return c_seq(&[eduction_sequence(o)]);
        }
    }
    if is_lazy(&a[0]) {
        return match seq_step(&a[0]) {
            Some(_) => a[0].clone(),
            None => V::Nil,
        };
    }
    let xs = seq_cow(&a[0]);
    if xs.is_empty() {
        V::Nil
    } else {
        listv(xs.into_owned())
    }
}

pub fn c_keys(a: &[V]) -> V {
    match map_entries(&a[0]) {
        Some(m) if !m.is_empty() => listv(m.iter().map(|(k, _)| k.clone()).collect()),
        _ => V::Nil,
    }
}

pub fn c_vals(a: &[V]) -> V {
    match map_entries(&a[0]) {
        Some(m) if !m.is_empty() => listv(m.iter().map(|(_, v)| v.clone()).collect()),
        _ => V::Nil,
    }
}

pub fn c_merge(a: &[V]) -> V {
    let mut cur = V::Nil;
    for m in a {
        if let V::Nil = m {
            continue;
        }
        cur = match &cur {
            V::Nil => m.clone(),
            _ => {
                let mut acc = cur.clone();
                for (k, v) in items(m).iter().map(|e| {
                    let kv = items(e);
                    (kv[0].clone(), kv[1].clone())
                }) {
                    acc = map_put(&acc, k, v);
                }
                acc
            }
        };
    }
    cur
}

pub fn c_reverse(a: &[V]) -> V {
    let mut xs = items(&a[0]);
    xs.reverse();
    listv(xs)
}

pub fn c_sort(a: &[V]) -> V {
    let mut xs = items(&a[0]);
    xs.sort_by(compare);
    listv(xs)
}

pub fn c_sort_by(a: &[V]) -> V {
    let mut xs = items(&a[1]);
    let mut keyed: Vec<(V, V)> = xs.drain(..).map(|x| (call(&a[0], &[x.clone()]), x)).collect();
    keyed.sort_by(|p, q| compare(&p.0, &q.0));
    listv(keyed.into_iter().map(|(_, x)| x).collect())
}

pub fn c_range(a: &[V]) -> V {
    let (start, end, step) = match a.len() {
        0 => return lazy_range(0, 1),
        1 => (0, to_i64(&a[0]), 1),
        2 => (to_i64(&a[0]), to_i64(&a[1]), 1),
        _ => (to_i64(&a[0]), to_i64(&a[1]), to_i64(&a[2])),
    };
    let mut out = Vec::new();
    let mut i = start;
    if step > 0 {
        while i < end {
            out.push(V::Int(i));
            i += step;
        }
    } else if step < 0 {
        while i > end {
            out.push(V::Int(i));
            i += step;
        }
    }
    listv(out)
}

pub fn c_map(a: &[V]) -> V {
    if a.len() == 1 { return xf_map(a[0].clone(), false, false); }
    if any_lazy(&a[1..]) {
        return lazy_map(a[0].clone(), a[1..].to_vec());
    }
    if a.len() == 2 {
        return listv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect());
    }
    let cols: Vec<Vec<V>> = a[1..].iter().map(items).collect();
    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);
    listv(
        (0..n)
            .map(|i| {
                let args: Vec<V> = cols.iter().map(|c| c[i].clone()).collect();
                call(&a[0], &args)
            })
            .collect(),
    )
}

pub fn c_mapv(a: &[V]) -> V {
    vecv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect())
}

pub fn c_filter(a: &[V]) -> V {
    if a.len() == 1 { return xf_filter(a[0].clone(), false); }
    if is_lazy(&a[1]) {
        return lazy_filter(a[0].clone(), a[1].clone(), false, false);
    }
    listv(
        items(&a[1])
            .into_iter()
            .filter(|x| truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_remove(a: &[V]) -> V {
    if a.len() == 1 { return xf_filter(a[0].clone(), true); }
    if is_lazy(&a[1]) {
        return lazy_filter(a[0].clone(), a[1].clone(), true, false);
    }
    listv(
        items(&a[1])
            .into_iter()
            .filter(|x| !truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_reduce(a: &[V]) -> V {
    if a.len() == 2 {
        return match seq_step(&a[1]) {
            Some((x, rest)) => reduce_from(&a[0], x, &rest),
            None => call(&a[0], &[]),
        };
    }
    reduce_from(&a[0], a[1].clone(), &a[2])
}

pub fn c_take(a: &[V]) -> V {
    if a.len() == 1 { return xf_take_drop(to_i64(&a[0]), true); }
    if is_lazy(&a[1]) {
        return lazy_take(to_i64(&a[0]), a[1].clone());
    }
    let n = to_i64(&a[0]).max(0) as usize;
    listv(items(&a[1]).into_iter().take(n).collect())
}

pub fn c_drop(a: &[V]) -> V {
    if a.len() == 1 { return xf_take_drop(to_i64(&a[0]), false); }
    if is_lazy(&a[1]) {
        return lazy_drop(to_i64(&a[0]), a[1].clone());
    }
    let n = to_i64(&a[0]).max(0) as usize;
    listv(items(&a[1]).into_iter().skip(n).collect())
}

pub fn c_concat(a: &[V]) -> V {
    if any_lazy(a) {
        return lazy_concat(a.to_vec(), 0, V::Nil);
    }
    let mut out = Vec::new();
    for c in a {
        out.extend(items(c));
    }
    listv(out)
}

// The most fixed parameters a function arity may have, as in Clojure.
const MAX_FIXED_ARITY: usize = 20;

// A lazy last argument is realized only up to one more than the largest
// fixed arity. If it has more items, the rest is passed as a Spread marker
// after them: no fixed arity can match that many arguments, and a variadic
// arity's rest_seq turns the marker back into the lazy tail, so
// (apply f (range)) works when f only takes a prefix.
pub fn c_apply(a: &[V]) -> V {
    let mut args: Vec<V> = a[1..a.len() - 1].to_vec();
    let last = &a[a.len() - 1];
    if is_lazy(last) {
        let mut cur = last.clone();
        loop {
            if args.len() > MAX_FIXED_ARITY {
                if seq_step(&cur).is_some() {
                    args.push(obj(ObjKind::Spread, "Spread", vec![(kw("tail"), cur)], Vec::new(), Vec::new()));
                }
                break;
            }
            match seq_step(&cur) {
                Some((x, rest)) => {
                    args.push(x);
                    cur = rest;
                }
                None => break,
            }
        }
    } else {
        args.extend(items(last));
    }
    match &a[0] {
        V::Fn(_) => call(&a[0], &args),
        _ => call(&a[0], &spread_args(&args)),
    }
}

pub fn c_some(a: &[V]) -> V {
    if is_lazy(&a[1]) {
        let mut cur = a[1].clone();
        while let Some((x, rest)) = seq_step(&cur) {
            let r = call(&a[0], &[x]);
            if truthy(&r) {
                return r;
            }
            cur = rest;
        }
        return V::Nil;
    }
    for x in items(&a[1]) {
        let r = call(&a[0], &[x]);
        if truthy(&r) {
            return r;
        }
    }
    V::Nil
}

pub fn c_every_Q(a: &[V]) -> V {
    if is_lazy(&a[1]) {
        let mut cur = a[1].clone();
        while let Some((x, rest)) = seq_step(&cur) {
            if !truthy(&call(&a[0], &[x])) {
                return V::Bool(false);
            }
            cur = rest;
        }
        return V::Bool(true);
    }
    V::Bool(items(&a[1]).into_iter().all(|x| truthy(&call(&a[0], &[x]))))
}

pub fn c_partial(a: &[V]) -> V {
    let f = a[0].clone();
    let bound: Vec<V> = a[1..].to_vec();
    fnv(move |xs: &[V]| {
        let mut all = bound.clone();
        all.extend_from_slice(xs);
        call(&f, &all)
    })
}

pub fn c_comp(a: &[V]) -> V {
    let fs: Vec<V> = a.to_vec();
    fnv(move |xs: &[V]| {
        let mut acc = if fs.is_empty() {
            xs[0].clone()
        } else {
            call(&fs[fs.len() - 1], xs)
        };
        for f in fs.iter().rev().skip(1) {
            acc = call(f, &[acc]);
        }
        acc
    })
}

// ---- atoms ----------------------------------------------------------------

pub fn c_atom(a: &[V]) -> V {
    V::Atom(Rc::new(RefCell::new(a[0].clone())))
}

pub fn c_deref(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => c.borrow().clone(),
        V::Ref(reference) => stm_read(reference),
        V::Obj(o) if o.kind == ObjKind::Delay => force_delay(o),
        V::Obj(o) if o.kind == ObjKind::Reduced => obj_field(o, "val"),
        V::Obj(o) if o.kind == ObjKind::Future => deref_pending(o, a),
        V::Obj(o) if o.kind == ObjKind::Agent => c_deref(&[obj_field(o, "state")]),
        _ => fail("deref expects a reference"),
    }
}

pub fn c_reset_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => {
            *c.borrow_mut() = a[1].clone();
            a[1].clone()
        }
        _ => fail("reset! expects an atom"),
    }
}

// The same object (pointer equality), or an equal scalar.
fn identical(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Vector(x), V::Vector(y)) | (V::List(x), V::List(y)) => Rc::ptr_eq(x, y),
        (V::Map(x), V::Map(y)) => Rc::ptr_eq(x, y),
        (V::Set(x), V::Set(y)) => Rc::ptr_eq(x, y),
        (V::Str(x), V::Str(y)) => Rc::ptr_eq(x, y) || x == y,
        (V::Lazy(x), V::Lazy(y)) => Rc::ptr_eq(x, y),
        (V::Obj(x), V::Obj(y)) => Rc::ptr_eq(x, y),
        _ => eq(a, b),
    }
}

// swap! retries when another thread changed the atom meanwhile.
fn swap_cell(c: &RefCell<V>, f: &V, extra: &[V]) -> (V, V) {
    loop {
        let old = c.borrow().clone();
        let mut args = vec![old.clone()];
        args.extend_from_slice(extra);
        let new = call(f, &args);
        let mut g = c.borrow_mut();
        if identical(&g, &old) {
            *g = new.clone();
            return (old, new);
        }
    }
}

pub fn c_swap_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => swap_cell(c, &a[1], &a[2..]).1,
        _ => fail("swap! expects an atom"),
    }
}

pub fn c_swap_vals_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => {
            let (old, new) = swap_cell(c, &a[1], &a[2..]);
            vecv(vec![old, new])
        }
        _ => fail("swap-vals! expects an atom"),
    }
}

pub fn c_reset_vals_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => vecv(vec![c.replace(a[1].clone()), a[1].clone()]),
        _ => fail("reset-vals! expects an atom"),
    }
}

pub fn c_compare_and_set_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => {
            let mut g = c.borrow_mut();
            if identical(&g, &a[1]) {
                *g = a[2].clone();
                V::Bool(true)
            } else {
                V::Bool(false)
            }
        }
        _ => fail("compare-and-set! expects an atom"),
    }
}

// ---- strings --------------------------------------------------------------

pub fn str_join(a: &[V]) -> V {
    let (sep, coll) = if a.len() == 1 {
        (String::new(), &a[0])
    } else {
        (disp(&a[0]), &a[1])
    };
    s(&items(coll).iter().map(disp).collect::<Vec<_>>().join(&sep))
}

pub fn str_upper_case(a: &[V]) -> V {
    s(&disp(&a[0]).to_uppercase())
}

pub fn str_lower_case(a: &[V]) -> V {
    s(&disp(&a[0]).to_lowercase())
}

pub fn str_trim(a: &[V]) -> V {
    s(disp(&a[0]).trim())
}

pub fn str_blank_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).trim().is_empty())
}

pub fn str_starts_with_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).starts_with(&disp(&a[1])))
}

pub fn str_ends_with_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).ends_with(&disp(&a[1])))
}

pub fn str_includes_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).contains(&disp(&a[1])))
}

// (str/split s re) and (str/split s re limit); a string separator is
// matched literally.
pub fn str_split(a: &[V]) -> V {
    let text = disp(&a[0]);
    let limit = a.get(2).map(|n| num(n) as usize).filter(|n| *n > 0);
    if is_regex(&a[1]) {
        return vecv(re_split(&text, &a[1], limit));
    }
    let sep = disp(&a[1]);
    let parts: Vec<V> = match limit {
        Some(n) => text.splitn(n, sep.as_str()).map(s).collect(),
        None => text.split(sep.as_str()).map(s).collect(),
    };
    vecv(parts)
}

pub fn str_split_lines(a: &[V]) -> V {
    vecv(disp(&a[0]).lines().map(s).collect())
}

// ---- Math functions ------------------------------------------------------------

pub fn math_sqrt(a: &[V]) -> V {
    V::Float(num(&a[0]).sqrt())
}

pub fn math_pow(a: &[V]) -> V {
    V::Float(num(&a[0]).powf(num(&a[1])))
}

pub fn math_sin(a: &[V]) -> V {
    V::Float(num(&a[0]).sin())
}

pub fn math_cos(a: &[V]) -> V {
    V::Float(num(&a[0]).cos())
}

pub fn math_max(a: &[V]) -> V {
    V::Float(num(&a[0]).max(num(&a[1])))
}

pub fn math_min(a: &[V]) -> V {
    V::Float(num(&a[0]).min(num(&a[1])))
}


// ---- more core functions --------------------------------------------------

pub fn c_empty(a: &[V]) -> V {
    match &a[0] {
        V::Vector(_) => vecv(Vec::new()),
        V::Map(m) => V::Map(Rc::new(m.empty())),
        V::Set(x) => V::Set(Rc::new(x.empty())),
        V::List(_) => listv(Vec::new()),
        V::Str(_) => s(""),
        _ => V::Nil,
    }
}

pub fn c_int_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(_)))
}

fn update_in_rec(m: &V, ks: &[V], f: &V, extra: &[V]) -> V {
    if ks.is_empty() {
        let mut args = vec![m.clone()];
        args.extend_from_slice(extra);
        return call(f, &args);
    }
    let cur = c_get(&[m.clone(), ks[0].clone()]);
    let nv = update_in_rec(&cur, &ks[1..], f, extra);
    c_assoc(&[m.clone(), ks[0].clone(), nv])
}

pub fn c_update(a: &[V]) -> V {
    update_in_rec(&a[0], &a[1..2], &a[2], &a[3..])
}

pub fn c_update_in(a: &[V]) -> V {
    update_in_rec(&a[0], &items(&a[1]), &a[2], &a[3..])
}

fn assoc_in_rec(m: &V, ks: &[V], v: &V) -> V {
    if ks.is_empty() {
        return v.clone();
    }
    let cur = c_get(&[m.clone(), ks[0].clone()]);
    let nv = assoc_in_rec(&cur, &ks[1..], v);
    c_assoc(&[m.clone(), ks[0].clone(), nv])
}

pub fn c_assoc_in(a: &[V]) -> V {
    assoc_in_rec(&a[0], &items(&a[1]), &a[2])
}

fn hash_of(v: &V) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match v {
        V::Vector(xs) | V::List(xs) => {
            "seq".hash(&mut h);
            for x in xs.iter() {
                hash_of(x).hash(&mut h);
            }
        }
        V::Lazy(_) => {
            "seq".hash(&mut h);
            for x in realize(v).iter() {
                hash_of(x).hash(&mut h);
            }
        }
        _ => pr(v, true).hash(&mut h),
    }
    h.finish() as i64
}

pub fn c_hash(a: &[V]) -> V {
    V::Int(hash_of(&a[0]))
}

pub fn c_partition_by(a: &[V]) -> V {
    if a.len() == 1 { return xf_partition(None, Some(a[0].clone())); }
    let mut groups: Vec<V> = Vec::new();
    let mut cur: Vec<V> = Vec::new();
    let mut last: Option<V> = None;
    for x in items(&a[1]) {
        let k = call(&a[0], &[x.clone()]);
        if let Some(prev) = &last {
            if !eq(prev, &k) {
                groups.push(listv(std::mem::take(&mut cur)));
            }
        }
        cur.push(x);
        last = Some(k);
    }
    if !cur.is_empty() {
        groups.push(listv(cur));
    }
    listv(groups)
}

pub fn c_keep(a: &[V]) -> V {
    if a.len() == 1 { return xf_map(a[0].clone(), false, true); }
    if is_lazy(&a[1]) {
        return lazy_filter(a[0].clone(), a[1].clone(), false, true);
    }
    listv(
        items(&a[1])
            .into_iter()
            .map(|x| call(&a[0], &[x]))
            .filter(|r| !matches!(r, V::Nil))
            .collect(),
    )
}


pub fn c_map_indexed(a: &[V]) -> V {
    if a.len() == 1 { return xf_map(a[0].clone(), true, false); }
    if is_lazy(&a[1]) {
        return lazy_map_indexed(a[0].clone(), 0, a[1].clone());
    }
    listv(
        items(&a[1])
            .into_iter()
            .enumerate()
            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))
            .collect(),
    )
}

pub fn c_keep_indexed(a: &[V]) -> V {
    if a.len() == 1 { return xf_map(a[0].clone(), true, true); }
    listv(
        items(&a[1])
            .into_iter()
            .enumerate()
            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))
            .filter(|r| !matches!(r, V::Nil))
            .collect(),
    )
}

pub fn c_take_while(a: &[V]) -> V {
    if a.len() == 1 { return xf_while(a[0].clone(), true); }
    if is_lazy(&a[1]) {
        return lazy_take_while(a[0].clone(), a[1].clone());
    }
    listv(
        items(&a[1])
            .into_iter()
            .take_while(|x| truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_drop_while(a: &[V]) -> V {
    if a.len() == 1 { return xf_while(a[0].clone(), false); }
    if is_lazy(&a[1]) {
        return lazy_drop_while(a[0].clone(), a[1].clone());
    }
    listv(
        items(&a[1])
            .into_iter()
            .skip_while(|x| truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_mapcat(a: &[V]) -> V {
    if a.len() == 1 { return c_comp(&[xf_map(a[0].clone(), false, false), fnv(c_cat)]); }
    if a.len() > 2 {
        return c_apply(&[fnv(c_concat), c_map(a)]);
    }
    if is_lazy(&a[1]) {
        return lazy_mapcat(a[0].clone(), a[1].clone(), V::Nil);
    }
    let mut out = Vec::new();
    for x in items(&a[1]) {
        out.extend(items(&call(&a[0], &[x])));
    }
    listv(out)
}

pub fn c_juxt(a: &[V]) -> V {
    let fs: Vec<V> = a.to_vec();
    fnv(move |xs: &[V]| vecv(fs.iter().map(|f| call(f, xs)).collect()))
}

pub fn c_complement(a: &[V]) -> V {
    let f = a[0].clone();
    fnv(move |xs: &[V]| V::Bool(!truthy(&call(&f, xs))))
}

pub fn c_constantly(a: &[V]) -> V {
    let v = a[0].clone();
    fnv(move |_xs: &[V]| v.clone())
}

// Groups are collected in plain vectors indexed by a map from key to
// position, then assembled into the result map once.
pub fn c_group_by(a: &[V]) -> V {
    let mut index = PMap::new();
    let mut groups: Vec<(V, Vec<V>)> = Vec::new();
    for x in items(&a[1]) {
        let k = call(&a[0], &[x.clone()]);
        match index.get(&k) {
            Some(V::Int(i)) => groups[*i as usize].1.push(x),
            _ => {
                index = index.assoc(k.clone(), V::Int(groups.len() as i64));
                groups.push((k, vec![x]));
            }
        }
    }
    map_from_pairs(groups.into_iter().map(|(k, xs)| (k, vecv(xs))).collect())
}

pub fn c_frequencies(a: &[V]) -> V {
    let mut index = PMap::new();
    let mut counts: Vec<(V, i64)> = Vec::new();
    for x in items(&a[0]) {
        match index.get(&x) {
            Some(V::Int(i)) => counts[*i as usize].1 += 1,
            _ => {
                index = index.assoc(x.clone(), V::Int(counts.len() as i64));
                counts.push((x, 1));
            }
        }
    }
    map_from_pairs(counts.into_iter().map(|(k, n)| (k, V::Int(n))).collect())
}

pub fn c_zipmap(a: &[V]) -> V {
    let ks = items(&a[0]);
    let vs = items(&a[1]);
    let mut out: Vec<(V, V)> = Vec::new();
    for (k, v) in ks.into_iter().zip(vs.into_iter()) {
        out.push((k, v));
    }
    mapv(out.into_iter().flat_map(|(k, v)| vec![k, v]).collect())
}

pub fn c_partition(a: &[V]) -> V {
    let n = to_i64(&a[0]).max(1) as usize;
    let (step, pad, coll) = match a.len() {
        2 => (n, None, &a[1]),
        3 => (to_i64(&a[1]).max(1) as usize, None, &a[2]),
        _ => (to_i64(&a[1]).max(1) as usize, Some(a[2].clone()), &a[3]),
    };
    let out = lazy_partition(n, step, pad, coll.clone());
    if is_lazy(coll) { out } else { listv(realize(&out)) }
}


pub fn c_distinct(a: &[V]) -> V {
    if a.is_empty() { return xf_distinct(false); }
    if is_lazy(&a[0]) {
        return lazy_distinct(a[0].clone(), Rc::new(Vec::new()));
    }
    let mut out: Vec<V> = Vec::new();
    for x in items(&a[0]) {
        if !out.iter().any(|y| eq(y, &x)) {
            out.push(x);
        }
    }
    listv(out)
}

// Volatiles behave like atoms here (single-threaded runtime).
pub fn c_volatile_B(a: &[V]) -> V {
    c_atom(a)
}

pub fn c_vreset_B(a: &[V]) -> V {
    c_reset_B(a)
}

pub fn c_vswap_B(a: &[V]) -> V {
    c_swap_B(a)
}

// Transients are ordinary values in this runtime: conj!/assoc! return new values.
// Transients are mutable boxes; conj!/assoc!/dissoc! update them in place and
// also accept plain collections (returning the new value).
pub fn c_transient(a: &[V]) -> V {
    c_atom(a)
}

pub fn c_persistent_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => c.borrow().clone(),
        other => other.clone(),
    }
}

fn transient_update(a: &[V], f: fn(&[V]) -> V) -> V {
    match &a[0] {
        V::Atom(c) => {
            let mut args = vec![c.borrow().clone()];
            args.extend_from_slice(&a[1..]);
            let new = f(&args);
            *c.borrow_mut() = new;
            a[0].clone()
        }
        _ => f(a),
    }
}

pub fn c_conj_B(a: &[V]) -> V {
    transient_update(a, c_conj)
}

pub fn c_assoc_B(a: &[V]) -> V {
    transient_update(a, c_assoc)
}

pub fn c_dissoc_B(a: &[V]) -> V {
    transient_update(a, c_dissoc)
}

pub fn c_disj_B(a: &[V]) -> V {
    transient_update(a, c_disj)
}

pub fn c_pop_B(a: &[V]) -> V {
    transient_update(a, c_pop)
}

pub fn c_pop(a: &[V]) -> V {
    match &a[0] {
        V::Vector(xs) if !xs.is_empty() => vecv(xs[..xs.len() - 1].to_vec()),
        V::List(xs) if !xs.is_empty() => listv(xs[1..].to_vec()),
        _ => fail("Can't pop empty collection"),
    }
}

pub fn c_peek(a: &[V]) -> V {
    match &a[0] {
        V::Vector(xs) => xs.last().cloned().unwrap_or(V::Nil),
        V::List(xs) => xs.first().cloned().unwrap_or(V::Nil),
        _ => V::Nil,
    }
}


fn flatten_into(x: &V, out: &mut Vec<V>) {
    match x {
        V::Vector(_) | V::List(_) => {
            for y in items(x) {
                flatten_into(&y, out);
            }
        }
        _ => out.push(x.clone()),
    }
}

pub fn c_flatten(a: &[V]) -> V {
    if is_lazy(&a[0]) || items(&a[0]).iter().any(is_lazy) {
        return lazy_flatten(vec![a[0].clone()]);
    }
    let mut out = Vec::new();
    for x in items(&a[0]) {
        flatten_into(&x, &mut out);
    }
    listv(out)
}

// ---- self-hosting helpers -------------------------------------------------
// Used by the self-hosted transpiler (selfhost/). They are ordinary core
// functions, so generated programs can use them too.

pub fn c_slurp(a: &[V]) -> V {
    match &a[0] {
        V::Str(p) => match std::fs::read_to_string(p.as_ref()) {
            Ok(x) => s(&x),
            Err(e) => fail(&format!("{}: {}", p, e)),
        },
        _ => fail("slurp expects a path string"),
    }
}

pub fn c_spit(a: &[V]) -> V {
    match (&a[0], &a[1]) {
        (V::Str(p), v) => {
            let text = match v {
                V::Str(x) => x.to_string(),
                _ => pr(v, false),
            };
            match std::fs::write(p.as_ref(), text) {
                Ok(_) => V::Nil,
                Err(e) => fail(&format!("{}: {}", p, e)),
            }
        }
        _ => fail("spit expects a path and a value"),
    }
}

pub fn c_argv(_a: &[V]) -> V {
    vecv(std::env::args().skip(1).map(|x| s(&x)).collect())
}

pub fn c_stdin_slurp(_a: &[V]) -> V {
    let mut out = String::new();
    match std::io::Read::read_to_string(&mut std::io::stdin(), &mut out) {
        Ok(_) => V::Str(Rc::from(out)),
        Err(e) => fail(&format!("reading stdin: {}", e)),
    }
}

pub fn c_exit(a: &[V]) -> V {
    let code = match a.first() {
        Some(V::Int(i)) => *i as i32,
        _ => 0,
    };
    std::process::exit(code)
}

pub fn c_parse_number(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => {
            if let Ok(i) = x.parse::<i64>() {
                V::Int(i)
            } else if let Ok(f) = x.parse::<f64>() {
                V::Float(f)
            } else {
                V::Nil
            }
        }
        _ => V::Nil,
    }
}

pub fn c_char_from_code(a: &[V]) -> V {
    match &a[0] {
        V::Int(i) => match char::from_u32(*i as u32) {
            Some(c) => s(&c.to_string()),
            None => V::Nil,
        },
        _ => V::Nil,
    }
}

/// Rust `{:?}` for a string, including the surrounding quotes.
pub fn c_rust_str(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => s(&format!("{:?}", x.as_ref())),
        _ => s(""),
    }
}

/// Rust `{:?}` for a char (the value is a one-character string).
pub fn c_rust_char(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => match x.chars().next() {
            Some(c) => s(&format!("{:?}", c)),
            None => s(""),
        },
        _ => s(""),
    }
}

/// Rust `{:?}` for an f64, so generated float literals round-trip.
pub fn c_rust_float(a: &[V]) -> V {
    match &a[0] {
        V::Float(f) => s(&format!("{:?}", f)),
        V::Int(i) => s(&format!("{}.0", i)),
        _ => s(""),
    }
}

pub fn c_rust_hex(a: &[V]) -> V {
    match &a[0] {
        V::Int(i) => s(&format!("{:x}", i)),
        _ => s(""),
    }
}

pub fn c_subs(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => {
            let chars: Vec<char> = x.chars().collect();
            let start = to_i64(&a[1]).max(0) as usize;
            let end = if a.len() > 2 {
                to_i64(&a[2]).max(0) as usize
            } else {
                chars.len()
            };
            let end = end.min(chars.len());
            let start = start.min(end);
            s(&chars[start..end].iter().collect::<String>())
        }
        _ => s(""),
    }
}

/// Characters of a string as one-character strings.
pub fn c_chars(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => vecv(x.chars().map(|c| s(&c.to_string())).collect()),
        _ => vecv(vec![]),
    }
}

pub fn c_eprintln(a: &[V]) -> V {
    eprintln!("{}", print_joined(a, false));
    V::Nil
}

pub fn c_char_code(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => match x.chars().next() {
            Some(c) => V::Int(c as i64),
            None => V::Nil,
        },
        _ => V::Nil,
    }
}

pub fn c_parse_hex(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => match u32::from_str_radix(x, 16) {
            Ok(n) => V::Int(n as i64),
            Err(_) => V::Nil,
        },
        _ => V::Nil,
    }
}

// (str/replace s match replacement): match is a string, char or regex;
// with a regex, replacement is a string ($1 names a group) or a function of
// the match.
pub fn str_replace(a: &[V]) -> V {
    let text = disp(&a[0]);
    if is_regex(&a[1]) {
        return s(&re_replace(&text, &a[1], &a[2], false));
    }
    s(&text.replace(disp(&a[1]).as_str(), disp(&a[2]).as_str()))
}

pub fn str_replace_first(a: &[V]) -> V {
    let text = disp(&a[0]);
    if is_regex(&a[1]) {
        return s(&re_replace(&text, &a[1], &a[2], true));
    }
    s(&text.replacen(disp(&a[1]).as_str(), disp(&a[2]).as_str(), 1))
}

pub fn str_capitalize(a: &[V]) -> V {
    let t = disp(&a[0]);
    let mut cs = t.chars();
    match cs.next() {
        Some(c) => s(&(c.to_uppercase().collect::<String>() + &cs.as_str().to_lowercase())),
        None => s(""),
    }
}

pub fn str_reverse(a: &[V]) -> V {
    s(&disp(&a[0]).chars().rev().collect::<String>())
}

pub fn str_triml(a: &[V]) -> V {
    s(disp(&a[0]).trim_start())
}

pub fn str_trimr(a: &[V]) -> V {
    s(disp(&a[0]).trim_end())
}

pub fn str_trim_newline(a: &[V]) -> V {
    s(disp(&a[0]).trim_end_matches(['\n', '\r']))
}

fn char_index(t: &str, byte: Option<usize>) -> V {
    byte.map_or(V::Nil, |b| V::Int(t[..b].chars().count() as i64))
}

pub fn str_index_of(a: &[V]) -> V {
    let t = disp(&a[0]);
    let from = a.get(2).map_or(0, |n| num(n) as usize);
    let off: usize = t.chars().take(from).map(char::len_utf8).sum();
    char_index(&t, t[off..].find(disp(&a[1]).as_str()).map(|b| b + off))
}

pub fn str_last_index_of(a: &[V]) -> V {
    let t = disp(&a[0]);
    char_index(&t, t.rfind(disp(&a[1]).as_str()))
}

// ---- entry point helpers --------------------------------------------------

pub fn run_main(body: fn()) {
    clj_run_main(body, false);
}

pub fn run_repl_main(body: fn()) {
    clj_run_main(body, true);
}

// Thrown Clojure values unwind as panics; only real panics are reported.
pub fn quiet_clj_panics() {
    panic::set_hook(Box::new(|info| {
        if info.payload().downcast_ref::<CljThrow>().is_none() {
            eprintln!("{}", info);
            CLJ_SOURCE_STACK.with(|stack| clj_print_source(&stack.borrow()));
        }
    }));
}

fn clj_run_main(body: fn(), repl: bool) {
    quiet_clj_panics();
    if let Err(p) = panic::catch_unwind(AssertUnwindSafe(|| {
        body();
        join_threads();
    })) {
        if p.is::<CljThrow>() {
            let _ = std::io::stdout().flush();
            eprintln!("Uncaught exception: {}", disp(&take_ex()));
            CLJ_THROW_SOURCE.with(|trace| clj_print_source(&trace.borrow()));
            if repl && std::env::var_os("CLJ2RUST_REPL_REDEFINE").is_none() {
                clj_commit_repl_state();
            }
            std::process::exit(1);
        }
        panic::resume_unwind(p);
    }
    let _ = std::io::stdout().flush();
    if repl {
        clj_commit_repl_state();
    }
}

fn clj_commit_repl_state() {
    if let Err(error) = clj_save_repl_state() {
        eprintln!("clj2rust: could not save REPL state: {error}");
        std::process::exit(1);
    }
}

// ---- compiler REPL --------------------------------------------------------

struct ReplDirectory(std::path::PathBuf);

impl ReplDirectory {
    fn create() -> std::io::Result<Self> {
        for attempt in 0..100 {
            let path = std::env::temp_dir().join(format!(
                "clj2rust-repl-{}-{attempt}", std::process::id()
            ));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists, "could not create a REPL workspace",
        ))
    }
}

impl Drop for ReplDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct ReplForm {
    text: String,
    line: usize,
    column: usize,
}

fn append_repl_form(source: &mut String, origins: &mut Vec<(usize, usize)>, form: &ReplForm) {
    for (index, _) in form.text.split('\n').enumerate() {
        origins.push((form.line + index, if index == 0 { form.column } else { 1 }));
    }
    source.push_str(&form.text);
    source.push('\n');
}

fn repl_error_location(error: &str, origins: &[(usize, usize)]) -> String {
    let Some(rest) = error.strip_prefix("line ") else {
        return error.to_string();
    };
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    let Ok(line) = rest[..digits].parse::<usize>() else {
        return error.to_string();
    };
    match line.checked_sub(1).and_then(|i| origins.get(i)) {
        Some((original, _)) => format!("line {original}{}", &rest[digits..]),
        None => error.to_string(),
    }
}

pub fn clj_repl(
    read: impl Fn(&str) -> Result<Vec<(String, String, String)>, String>,
    compile: impl Fn(&str) -> Result<String, String>,
) -> Result<(), String> {
    use std::io::{BufRead, IsTerminal};
    use std::process::{Command, Stdio};

    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();
    let mut stdin = stdin.lock();
    let dir = ReplDirectory::create().map_err(|e| e.to_string())?;
    let rust = dir.0.join("session.rs");
    let state = dir.0.join("state");
    let exe = dir.0.join(format!("session{}", std::env::consts::EXE_SUFFIX));
    let mut definitions = Vec::<(String, ReplForm)>::new();
    let mut pending = String::new();
    let mut incomplete = None;
    let mut input_line = 0;
    let mut pending_line = 1;

    if interactive {
        println!("clj2rust REPL (:help for commands)");
    }
    loop {
        if interactive {
            print!("{}", if pending.is_empty() { "user=> " } else { "... " });
            std::io::stdout().flush().map_err(|e| e.to_string())?;
        }
        let mut line = String::new();
        if stdin.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return match incomplete {
                Some(error) => Err(error),
                None => Ok(()),
            };
        }
        input_line += 1;
        if line.trim() == ":quit" {
            return Ok(());
        }
        if pending.is_empty() && line.trim() == ":help" {
            println!("Enter Clojure forms. :reset clears definitions; :quit exits.");
            continue;
        }
        if pending.is_empty() && line.trim() == ":reset" {
            definitions.clear();
            match std::fs::remove_file(&state) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
            continue;
        }
        if pending.is_empty() {
            pending_line = input_line;
        }
        pending.push_str(&line);

        let forms = match read(&pending) {
            Ok(forms) => forms,
            Err(error) if error.contains(": unexpected end of input")
                || error.contains(": unterminated string") =>
            {
                incomplete = Some(error);
                continue;
            }
            Err(error) => {
                eprintln!("clj2rust: {error}");
                pending.clear();
                incomplete = None;
                continue;
            }
        };
        pending.clear();
        incomplete = None;

        let mut line = pending_line;
        let mut column = 1;
        for (text, kind, name) in forms {
            let form = ReplForm { text, line, column };
            for ch in form.text.chars() {
                if ch == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            let mut next = definitions.clone();
            if !kind.is_empty() {
                // Unnamed definitions (methods, extensions) are keyed by their text.
                let key = match kind.as_str() {
                    "ns" => ":ns".to_string(),
                    "defmethod" | "extend-type" | "extend-protocol" | "derive" => {
                        format!("{kind} {}", form.text.trim())
                    }
                    _ => name.clone(),
                };
                if let Some((_, previous)) = next.iter_mut().find(|(k, _)| *k == key) {
                    if kind == "defonce" {
                        println!("{name}");
                        continue;
                    }
                    *previous = form.clone();
                } else {
                    next.push((key, form.clone()));
                }
            }
            let mut source = String::new();
            let mut origins = Vec::new();
            for (_, definition) in &next {
                append_repl_form(&mut source, &mut origins, definition);
            }
            if kind.is_empty() {
                source.push_str("(prn\n");
                origins.push((form.line, form.column));
                append_repl_form(&mut source, &mut origins, &form);
                source.push(')');
            } else if matches!(kind.as_str(), "def" | "defonce") {
                source.push_str(&format!("(do {name})"));
                origins.push((form.line, form.column));
            }
            let program = match compile(&source) {
                Ok(program) => program,
                Err(error) => {
                    eprintln!("clj2rust: {}", repl_error_location(&error, &origins));
                    continue;
                }
            };
            std::fs::write(&rust, &program).map_err(|e| e.to_string())?;
            if !clj_rustc(&rust, &exe, "<repl>", &source, &program, &origins)? {
                continue;
            }
            let mut child = Command::new(&exe);
            child.env("CLJ2RUST_REPL_STATE", &state);
            child.env_remove("CLJ2RUST_REPL_REDEFINE");
            if !name.is_empty() {
                child.env("CLJ2RUST_REPL_REDEFINE", &name);
            }
            let status = child
                .stdin(Stdio::null())
                .status()
                .map_err(|e| format!("could not run REPL form: {e}"))?;
            if status.success() {
                definitions = next;
                if !kind.is_empty() && !name.is_empty() {
                    println!("{name}");
                }
            }
        }
    }
}

pub fn c_clj_repl(args: &[V]) -> V {
    let invoke = |callback: &V, source: &str| {
        let result = call(callback, &[s(source)]);
        let fields = items(&result);
        match fields.as_slice() {
            [V::Nil, value] => Ok(value.clone()),
            [error, _] => Err(pr(error, false)),
            _ => unreachable!("REPL callback must return [error value]"),
        }
    };
    let result = clj_repl(
        |source| {
            Ok(items(&invoke(&args[0], source)?)
                .iter()
                .map(|form| {
                    let fields = items(form);
                    (pr(&fields[0], false), pr(&fields[1], false), pr(&fields[2], false))
                })
                .collect())
        },
        |source| invoke(&args[1], source).map(|program| pr(&program, false)),
    );
    match result {
        Ok(()) => V::Nil,
        Err(error) => fail(&error),
    }
}

// Generated expressions carry nested location comments in mapped builds.
#[derive(Clone, Copy)]
struct CljSpan {
    start: (usize, usize),
    end: (usize, usize),
    source: (usize, usize),
}

fn clj_spans(program: &str) -> Vec<CljSpan> {
    let mut open = Vec::new();
    let mut spans = Vec::new();
    for (index, text) in program.lines().enumerate() {
        let line = index + 1;
        let Some(marker) = text.strip_prefix("/*@clj:") else { continue };
        let Some((location, code)) = marker.split_once("*/") else { continue };
        if location == "end" {
            if let Some((start, source)) = open.pop() {
                spans.push(CljSpan { start, end: (line, 1), source });
            }
        } else if let Some((ln, col)) = location.split_once(':') {
            if let (Ok(ln), Ok(col)) = (ln.parse(), col.parse()) {
                open.push(((line, text.len() - code.len() + 1), (ln, col)));
            }
        }
    }
    spans.sort_by_key(|span| span.start);
    spans
}

fn clj_json_string(text: &str) -> String {
    let mut result = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            ch if ch.is_control() => result.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => result.push(ch),
        }
    }
    result.push('"');
    result
}

pub fn clj_write_rust(
    input: &str, source: &str, output: &str, program: &str, mapped: bool, build: bool,
) -> Result<(), String> {
    std::fs::write(output, program).map_err(|e| format!("{output}: {e}"))?;
    if mapped || build {
        let path = format!("{output}.map");
        let mut map = format!("{{\"version\":1,\"source\":{},\"spans\":[\n", clj_json_string(input));
        for (index, span) in clj_spans(program).iter().enumerate() {
            if index != 0 {
                map.push_str(",\n");
            }
            let (start_line, start_col) = span.start;
            let (end_line, end_col) = span.end;
            let (line, column) = span.source;
            map.push_str(&format!(
                "  {{\"generatedStart\":[{start_line},{start_col}],\"generatedEnd\":[{end_line},{end_col}],\"original\":[{line},{column}]}}"
            ));
        }
        map.push_str("\n]}\n");
        std::fs::write(&path, map).map_err(|e| format!("{path}: {e}"))?;
    }
    if build {
        let exe = format!("{output}.bin{}", std::env::consts::EXE_SUFFIX);
        if !clj_rustc(std::path::Path::new(output), std::path::Path::new(&exe), input, source, program, &[])? {
            return Err("rustc failed".to_string());
        }
    }
    Ok(())
}

/// Prints compiler diagnostics and adds a "Clojure source" note for every
/// location that maps back to the translated program.
fn clj_report_diagnostics(
    diagnostics: &str, rust_path: &str, input: &str, source: &str, program: &str,
    origins: &[(usize, usize)],
) {
    let spans = clj_spans(program);
    let source_lines: Vec<_> = source.lines().collect();
    for diagnostic in diagnostics.lines() {
        eprintln!("{diagnostic}");
        let trimmed = diagnostic.trim_start();
        let Some(location) = trimmed.strip_prefix("--> ").or_else(|| trimmed.strip_prefix("::: ")) else {
            continue;
        };
        let Some(location) = location.strip_prefix(rust_path).and_then(|p| p.strip_prefix(':')) else {
            continue;
        };
        let Some((line, column)) = location.split_once(':') else { continue };
        let (Ok(line), Ok(column)) = (line.parse(), column.parse()) else { continue };
        if let Some(span) = spans.iter().rev().find(|span| span.start <= (line, column) && (line, column) < span.end) {
            let (line, column) = span.source;
            let (original_line, original_column) = origins.get(line.saturating_sub(1))
                .map_or((line, column), |&(line, start_column)| (line, start_column + column - 1));
            eprintln!("  Clojure source: {input}:{original_line}:{original_column}");
            if let Some(text) = source_lines.get(line.saturating_sub(1)) {
                eprintln!("  | {text}");
                eprintln!("  | {}^", " ".repeat(column.saturating_sub(1)));
            }
        }
    }
}

fn clj_rustc(
    rust: &std::path::Path, exe: &std::path::Path, input: &str, source: &str, program: &str,
    origins: &[(usize, usize)],
) -> Result<bool, String> {
    use std::process::{Command, Stdio};
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let result = Command::new(rustc)
        .args(["--edition=2021", "--color=never", "--crate-name", "clj_program", "-o"])
        .arg(exe)
        .arg(rust)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run rustc: {e}"))?;
    clj_report_diagnostics(
        &String::from_utf8_lossy(&result.stderr),
        &rust.to_string_lossy(),
        input,
        source,
        program,
        origins,
    );
    Ok(result.status.success())
}

/// Compiles a generated project with Cargo, mapping diagnostics back to the
/// Clojure source.  Cargo invokes rustc from the package root, so the paths
/// in its diagnostics are relative to the project directory.
fn clj_cargo_build(
    dir: &str, input: &str, source: &str, program: &str,
) -> Result<bool, String> {
    use std::process::{Command, Stdio};
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let result = Command::new(cargo)
        .args(["build", "--color", "never"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run cargo: {e}"))?;
    clj_report_diagnostics(
        &String::from_utf8_lossy(&result.stderr),
        "src/main.rs",
        input,
        source,
        program,
        &[],
    );
    Ok(result.status.success())
}

pub fn c_write_rust(args: &[V]) -> V {
    match clj_write_rust(
        &pr(&args[0], false), &pr(&args[1], false), &pr(&args[2], false), &pr(&args[3], false),
        matches!(args[4], V::Bool(true)), matches!(args[5], V::Bool(true)),
    ) {
        Ok(()) => V::Nil,
        Err(error) => fail(&error),
    }
}

/// A Cargo package name for a project directory.  Cargo accepts letters,
/// digits, `-` and `_`; everything else becomes `_`, and the name may not
/// start with a digit.
fn clj_package_name(dir: &str, input: &str) -> String {
    let base = std::path::Path::new(dir)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .map(str::to_string)
        .or_else(|| {
            std::path::Path::new(input)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "clj2rust-app".to_string());
    let mut name: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else if ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    while name.ends_with('-') || name.ends_with('_') {
        name.pop();
    }
    if name.is_empty() {
        "clj2rust-app".to_string()
    } else if name.starts_with(|ch: char| ch.is_ascii_digit())
        || matches!(name.as_str(), "build" | "deps" | "examples" | "incremental")
    {
        format!("app-{name}")
    } else {
        name
    }
}

/// Writes the generated program as a minimal Cargo project:
/// `<dir>/Cargo.toml`, `<dir>/src/main.rs` and `<dir>/.gitignore`.
pub fn clj_write_project(
    input: &str, source: &str, dir: &str, program: &str, mapped: bool, build: bool,
    dependencies: &[(String, bool)],
) -> Result<(), String> {
    let mut entries = std::collections::BTreeMap::new();
    for (dependency, is_path) in dependencies {
        let (name, value) = dependency.split_once('=')
            .ok_or_else(|| format!("expected Rust dependency NAME=VALUE: {dependency}"))?;
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            || value.is_empty() {
            return Err(format!("invalid Rust dependency: {dependency}"));
        }
        let value = if *is_path {
            let path = std::fs::canonicalize(value).map_err(|error| format!("{value}: {error}"))?;
            let path = path.to_str().ok_or("Rust dependency path must be UTF-8")?;
            format!("{{ path = {} }}", clj_toml_string(path)?)
        } else {
            clj_toml_string(value)?
        };
        if entries.insert(name, value).is_some() {
            return Err(format!("duplicate Rust dependency: {name}"));
        }
    }
    let dependencies: String = entries.into_iter().map(|(name, value)| format!("{name} = {value}\n")).collect();
    let root = std::path::Path::new(dir);
    let src = root.join("src");
    std::fs::create_dir_all(&src).map_err(|e| format!("{dir}: {e}"))?;

    let name = clj_package_name(dir, input);
    let manifest = root.join("Cargo.toml");
    let cargo = format!(
        "# Generated by clj2rust.\n[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependencies}\n[workspace]\n"
    );
    std::fs::write(&manifest, cargo).map_err(|e| format!("{}: {e}", manifest.display()))?;

    let gitignore = root.join(".gitignore");
    std::fs::write(&gitignore, "/target\n").map_err(|e| format!("{}: {e}", gitignore.display()))?;

    let main = src.join("main.rs");
    clj_write_rust(input, source, &main.to_string_lossy(), program, mapped || build, false)?;

    if build && !clj_cargo_build(dir, input, source, program)? {
        return Err("cargo build failed".to_string());
    }
    Ok(())
}

fn clj_toml_string(value: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) {
        return Err("Rust dependency contains a control character".into());
    }
    Ok(format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
}

pub fn c_write_project(args: &[V]) -> V {
    let dependencies = args.get(6).map_or_else(Vec::new, |value| {
        items(value).iter().map(|entry| {
            let pair = items(entry);
            (pr(&pair[0], false), truthy(&pair[1]))
        }).collect()
    });
    match clj_write_project(
        &pr(&args[0], false), &pr(&args[1], false), &pr(&args[2], false), &pr(&args[3], false),
        matches!(args[4], V::Bool(true)), matches!(args[5], V::Bool(true)),
        &dependencies,
    ) {
        Ok(()) => V::Nil,
        Err(error) => fail(&error),
    }
}

pub fn clj_rust_expression(kind: &str, code: &str, arguments: &str) -> String {
    if kind == "rust/expr" {
        format!("(|args: &[V]| -> V {{\n{code}\n}})(&[{arguments}])")
    } else {
        format!("(({code}) as fn(&[V]) -> V)(&[{arguments}])")
    }
}

pub fn c_rust_expression(args: &[V]) -> V {
    s(&clj_rust_expression(&disp(&args[0]), &disp(&args[1]), &disp(&args[2])))
}

// Convert the shared macro interpreter's forms to the self-hosted compiler's AST.
fn clj_form_value(form: &crate::reader::Form) -> V {
    use crate::reader::K;

    let seq = |forms: &[crate::reader::Form]| vecv(forms.iter().map(clj_form_value).collect());
    let (kind, value) = match &form.k {
        K::Nil => ("nil", V::Nil),
        K::Bool(v) => ("bool", V::Bool(*v)),
        K::Int(v) => ("int", V::Int(*v)),
        K::Float(v) => ("float", V::Float(*v)),
        K::Ratio(p, q) => ("ratio", vecv(vec![V::Int(*p), V::Int(*q)])),
        K::Str(v) => ("str", s(v)),
        K::Char(v) => ("char", s(&v.to_string())),
        K::Kw(v) => ("kw", s(v)),
        K::Sym(v) => ("sym", s(v)),
        K::List(v) => ("list", seq(v)),
        K::Vector(v) => ("vector", seq(v)),
        K::Set(v) => ("set", seq(v)),
        K::Map(v) => ("map", seq(v)),
        K::FnLit(v) => ("fnlit", seq(v)),
        K::Quote(v) => ("quote", clj_form_value(v)),
        K::Deref(v) => ("deref", clj_form_value(v)),
        K::SyntaxQuote(v) => ("syntax-quote", clj_form_value(v)),
        K::Unquote(v) => ("unquote", clj_form_value(v)),
        K::UnquoteSplice(v) => ("unquote-splice", clj_form_value(v)),
    };
    mapv(vec![
        kw("k"), kw(kind), kw("v"), value,
        kw("line"), V::Int(form.line as i64),
        kw("column"), V::Int(form.column as i64),
    ])
}

fn clj_read_forms(source: &str) -> Result<Vec<crate::reader::Form>, String> {
    let mut reader = crate::reader::Reader::new(source);
    let mut forms = Vec::new();
    while let Some(form) = reader.next_form()? {
        forms.push(form);
    }
    Ok(forms)
}

fn clj_source_roots(value: &V) -> Vec<std::path::PathBuf> {
    items(value).iter().map(|root| std::path::PathBuf::from(disp(root))).collect()
}

pub fn c_project_source_path(args: &[V]) -> V {
    let source = std::fs::canonicalize(disp(&args[0]));
    let root = std::fs::canonicalize(disp(&args[1]));
    let (Ok(source), Ok(root)) = (source, root) else { return args[0].clone() };
    let root = root.parent().unwrap_or(&root);
    let mut source_parts = source.components().peekable();
    let mut root_parts = root.components().peekable();
    while source_parts.peek().is_some() && source_parts.peek() == root_parts.peek() {
        source_parts.next();
        root_parts.next();
    }
    let mut relative = std::path::PathBuf::new();
    for _ in root_parts { relative.push(".."); }
    for part in source_parts { relative.push(part.as_os_str()); }
    s(&relative.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
}

fn clj_project_files(path: &std::path::Path, scan: bool, files: &mut std::collections::BTreeSet<std::path::PathBuf>) -> std::io::Result<()> {
    if path.is_dir() && scan {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if entry.file_type()?.is_dir() && !matches!(name.to_str(), Some(".git" | "target")) {
                clj_project_files(&entry.path(), true, files)?;
            } else if matches!(entry.path().extension().and_then(|x| x.to_str()), Some("clj" | "cljc")) {
                files.insert(entry.path());
            }
        }
    } else if path.is_file() {
        files.insert(path.to_path_buf());
    }
    Ok(())
}

pub fn c_project_snapshot(args: &[V]) -> V {
    use std::hash::{Hash, Hasher};
    let mut files = std::collections::BTreeSet::new();
    for value in items(&args[0]) {
        let path = std::path::PathBuf::from(disp(&value));
        let _ = clj_project_files(&path, true, &mut files);
    }
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for file in files {
        file.hash(&mut hash);
        std::fs::read(file).ok().hash(&mut hash);
    }
    V::Int(hash.finish() as i64)
}

pub fn c_project_pause(_args: &[V]) -> V {
    std::thread::sleep(std::time::Duration::from_millis(350));
    V::Nil
}

fn clj_json_value(value: &V) -> String {
    match value {
        V::Nil => "null".into(),
        V::Bool(value) => value.to_string(),
        V::Int(value) => value.to_string(),
        V::Str(value) => clj_json_string(value),
        V::Vector(values) => format!("[{}]", values.iter().map(clj_json_value).collect::<Vec<_>>().join(",")),
        V::Map(values) => format!("{{{}}}", values.iter().map(|(key, value)| {
            let key = match key { V::Kw(key) => key.to_string(), _ => disp(key) };
            format!("{}:{}", clj_json_string(&key), clj_json_value(value))
        }).collect::<Vec<_>>().join(",")),
        _ => fail("unsupported JSON value"),
    }
}

pub fn c_project_json(args: &[V]) -> V {
    s(&clj_json_value(&args[0]))
}

pub fn c_project_diagnostic(args: &[V]) -> V {
    let message = disp(&args[0]);
    let mut fields = vec![kw("severity"), s("error"), kw("message"), s(&message)];
    if let Some((location, rest)) = message.lines().next().unwrap_or("").split_once(": line ") {
        let (file, namespace) = location.split_once(" (namespace ").map_or((location, None), |(file, ns)| {
            (file, ns.strip_suffix(')'))
        });
        fields.extend([kw("file"), s(file)]);
        if let Some(namespace) = namespace { fields.extend([kw("namespace"), s(namespace)]); }
        if let Some(line) = rest.split(':').next().and_then(|line| line.parse::<i64>().ok()) {
            fields.extend([kw("line"), V::Int(line)]);
        }
    }
    mapv(fields)
}

pub fn c_project_test_specs(args: &[V]) -> V {
    use crate::reader::K;
    let mut files = std::collections::BTreeSet::new();
    for path in clj_source_roots(&args[0]) {
        clj_project_files(&path, true, &mut files)
            .unwrap_or_else(|error| fail(&format!("{}: {error}", path.display())));
    }
    let mut specs = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| fail(&format!("{}: {error}", path.display())));
        let forms = clj_read_forms(&source)
            .unwrap_or_else(|error| fail(&format!("{}: {error}", path.display())));
        let mut tests = Vec::new();
        for form in &forms {
            if let K::List(parts) = &form.k {
                if matches!(parts.first().map(|x| &x.k), Some(K::Sym(head)) if head.rsplit('/').next() == Some("deftest")) {
                    match parts.get(1).map(|x| &x.k) {
                        Some(K::Sym(name)) if !name.contains('/') => tests.push(s(name)),
                        _ => fail(&format!("{}: line {}: deftest needs a test name", path.display(), form.line)),
                    }
                }
            }
        }
        if !tests.is_empty() {
            let namespace = crate::link::ns_name(&forms)
                .unwrap_or_else(|| fail(&format!("{}: tests require an ns form", path.display())));
            specs.push(vecv(vec![s(&namespace), vecv(tests)]));
        }
    }
    vecv(specs)
}

pub fn c_project_test_workspace(args: &[V]) -> V {
    let directory = ReplDirectory::create().unwrap_or_else(|error| fail(&error.to_string()));
    let namespace = directory.0.join("clojure");
    std::fs::create_dir(&namespace).unwrap_or_else(|error| fail(&error.to_string()));
    std::fs::write(namespace.join("test.clj"), disp(&args[0]))
        .unwrap_or_else(|error| fail(&error.to_string()));
    call(&args[1], &[s(&directory.0.to_string_lossy())])
}

pub fn c_project_test_case(args: &[V]) -> V {
    match catch_clj(|| call(&args[1], &[])) {
        Ok(_) => {
            println!("ok {}", disp(&args[0]));
            V::Bool(true)
        }
        Err(error) => {
            eprintln!("FAIL {}: {}", disp(&args[0]), disp(&error));
            CLJ_THROW_SOURCE.with(|trace| clj_print_source(&trace.borrow()));
            V::Bool(false)
        }
    }
}

pub fn c_project_test_run(args: &[V]) -> V {
    let path = std::path::PathBuf::from(disp(&args[0]));
    let rust = path.join("tests.rs");
    let executable = path.join(format!("tests{}", std::env::consts::EXE_SUFFIX));
    let manifest = std::fs::canonicalize(disp(&args[1])).unwrap_or_else(|error| fail(&error.to_string()));
    let program = disp(&args[2]);
    std::fs::write(&rust, &program).unwrap_or_else(|error| fail(&error.to_string()));
    if !clj_rustc(&rust, &executable, "", "", &program, &[]).unwrap_or_else(|error| fail(&error)) {
        fail("could not compile project tests");
    }
    let status = std::process::Command::new(executable)
        .current_dir(manifest.parent().unwrap_or(&manifest))
        .status()
        .unwrap_or_else(|error| fail(&error.to_string()));
    V::Int(i64::from(status.code().unwrap_or(1)))
}

pub fn c_project_manifest(args: &[V]) -> V {
    let input = disp(&args[0]);
    let path = std::path::PathBuf::from(&input);
    let manifest = if path.is_dir() { path.join("project.clj") } else { path };
    let identity = std::fs::canonicalize(&manifest)
        .unwrap_or_else(|error| fail(&format!("{}: {error}", manifest.display())));
    if !identity.is_file() {
        fail(&format!("{}: expected a project file", manifest.display()));
    }
    vecv(vec![s(&manifest.to_string_lossy()), s(&identity.to_string_lossy())])
}

pub fn c_project_scaffold(args: &[V]) -> V {
    let directory = std::path::PathBuf::from(disp(&args[0]));
    let namespace = disp(&args[1]);
    let relative = std::path::Path::new(&namespace);
    if !relative.starts_with("src") || relative.components().count() != 2
        || !relative.components().all(|part| matches!(part, std::path::Component::Normal(_))) {
        fail("invalid scaffold namespace path");
    }
    std::fs::create_dir(&directory)
        .unwrap_or_else(|error| fail(&format!("{}: {error}", directory.display())));
    let source = directory.join(relative);
    let files = [
        (directory.join("project.clj"), disp(&args[2])),
        (source.join("core.cljc"), disp(&args[3])),
        (source.join("greeting.cljc"), disp(&args[4])),
    ];
    let mut created = Vec::new();
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir(directory.join("src"))?;
        std::fs::create_dir(&source)?;
        for (path, content) in &files {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
            created.push(path);
            file.write_all(content.as_bytes())?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        for path in created { let _ = std::fs::remove_file(path); }
        let _ = std::fs::remove_dir(&source);
        let _ = std::fs::remove_dir(directory.join("src"));
        let _ = std::fs::remove_dir(&directory);
        fail(&format!("{}: {error}", directory.display()));
    }
    V::Nil
}

pub fn c_project_entry(args: &[V]) -> V {
    let namespace = disp(&args[0]);
    let roots = clj_source_roots(&args[1]);
    match crate::link::find_namespace(&namespace, &roots, true) {
        Ok(Some((path, _))) => s(&path.to_string_lossy()),
        Ok(None) => fail("a built-in namespace cannot be the project entry"),
        Err(error) => fail(&error),
    }
}

pub fn c_expand_macros(args: &[V]) -> V {
    let source = pr(&args[0], false);
    let input = pr(&args[1], false);
    let path = std::path::Path::new(&input);
    let base = path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let project_roots = args.get(4).filter(|roots| !matches!(roots, V::Nil));
    let forms = clj_read_forms(&source).unwrap_or_else(|error| fail(&error));
    let (forms, locations) = match project_roots {
        Some(roots) => crate::macros::expand_with_locations(forms, clj_source_roots(roots), Some(path)),
        None => crate::macros::expand_program(forms, base).map(|forms| (forms, Vec::new())),
    }.unwrap_or_else(|error| fail(&error));
    let live = args.get(2).is_some_and(truthy)
        .then(|| crate::dce::reachable_functions(&forms, args.get(3).is_none_or(truthy)));
    vecv(forms.iter().enumerate().map(|(index, form)| {
        let mut value = clj_form_value(form);
        if let Some(location) = locations.get(index) {
            value = c_assoc(&[
                value, kw("file"), s(&location.file.to_string_lossy()),
                kw("namespace"), s(&location.namespace),
            ]);
            let mut traces = std::collections::BTreeMap::<_, Vec<V>>::new();
            for trace in &location.macro_traces {
                traces.entry((trace.line, trace.column)).or_default().push(s(&trace.note));
            }
            if !traces.is_empty() {
                let traces = traces.into_iter().map(|((line, column), notes)| {
                    (vecv(vec![V::Int(line as i64), V::Int(column as i64)]), vecv(notes))
                }).collect();
                value = c_assoc(&[value, kw("macro-traces"), map_from_pairs(traces)]);
            }
        }
        if live.as_ref().is_some_and(|names| {
            crate::dce::function_name(form).is_some_and(|name| !names.contains(name))
        }) {
            value = c_assoc(&[value, kw("dead-function?"), V::Bool(true)]);
        }
        value
    }).collect())
}

type CljGlobals = std::collections::BTreeMap<String, V>;

static CLJ_REPL_GLOBALS: Global<CljGlobals> = Global::new(|| RefCell::new(clj_load_repl_state()));

fn clj_repl_global(name: &str, initialize: impl FnOnce() -> V) -> V {
    if let Some(value) = CLJ_REPL_GLOBALS.with(|state| state.borrow().get(name).cloned()) {
        return value;
    }
    let value = initialize();
    CLJ_REPL_GLOBALS.with(|state| state.borrow_mut().insert(name.to_string(), value.clone()));
    value
}

fn clj_load_repl_state() -> CljGlobals {
    let mut globals = CljGlobals::new();
    if let Some(path) = std::env::var_os("CLJ2RUST_REPL_STATE") {
        if let Ok(data) = std::fs::read(path) {
            let mut bytes = data.as_slice();
            let mut cells = Vec::new();
            while !bytes.is_empty() {
                let entry = clj_read_string(&mut bytes)
                    .and_then(|name| clj_read_value(&mut bytes, &mut cells).map(|value| (name, value)));
                let Some((name, value)) = entry else { fail("invalid REPL state") };
                globals.insert(name, value);
            }
        }
    }
    if let Ok(name) = std::env::var("CLJ2RUST_REPL_REDEFINE") {
        globals.remove(&name);
    }
    globals
}

fn clj_save_repl_state() -> std::io::Result<()> {
    let Some(path) = std::env::var_os("CLJ2RUST_REPL_STATE") else { return Ok(()) };
    let path = std::path::PathBuf::from(path);
    let mut bytes = Vec::new();
    let mut cells = std::collections::HashMap::new();
    CLJ_REPL_GLOBALS.with(|state| {
        for (name, value) in state.borrow().iter() {
            let start = bytes.len();
            let cell_count = cells.len();
            clj_write_string(&mut bytes, name);
            if !clj_write_value(&mut bytes, &mut cells, value) {
                // Functions are executable code and are rebuilt from their definitions.
                bytes.truncate(start);
                cells.retain(|_, index| *index < cell_count);
            }
        }
    });
    let temporary = path.with_extension("new");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, path)
}

fn clj_write_string(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
}

type CljCellIds = std::collections::HashMap<*const (), usize>;

fn clj_write_cell(bytes: &mut Vec<u8>, cells: &mut CljCellIds, ptr: *const (), tag: u8) -> bool {
    if let Some(index) = cells.get(&ptr) {
        bytes.push(b'r');
        bytes.extend_from_slice(&(*index as u64).to_le_bytes());
        false
    } else {
        cells.insert(ptr, cells.len());
        bytes.push(tag);
        true
    }
}

fn clj_write_value(bytes: &mut Vec<u8>, cells: &mut CljCellIds, value: &V) -> bool {
    match value {
        V::Nil => bytes.push(b'n'),
        V::Bool(value) => bytes.push(if *value { b't' } else { b'f' }),
        V::Int(value) => {
            bytes.push(b'i');
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        V::Float(value) => {
            bytes.push(b'd');
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        V::Ratio(p, q) => {
            bytes.push(b'Q');
            bytes.extend_from_slice(&p.to_le_bytes());
            bytes.extend_from_slice(&q.to_le_bytes());
        }
        V::Char(value) => {
            bytes.push(b'c');
            bytes.extend_from_slice(&(*value as u64).to_le_bytes());
        }
        V::Str(text) | V::Kw(text) | V::Sym(text) => {
            bytes.push(match value { V::Str(_) => b's', V::Kw(_) => b'k', _ => b'y' });
            clj_write_string(bytes, text);
        }
        V::Vector(values) | V::List(values) => {
            bytes.push(match value { V::Vector(_) => b'v', _ => b'l' });
            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
            return values.iter().all(|value| clj_write_value(bytes, cells, value));
        }
        V::Set(values) => {
            bytes.push(b'e');
            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
            return values.iter().all(|value| clj_write_value(bytes, cells, value));
        }
        V::Map(values) => {
            bytes.push(b'm');
            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
            return values.iter().all(|(key, value)| {
                clj_write_value(bytes, cells, key) && clj_write_value(bytes, cells, value)
            });
        }
        // Lazy seqs may be infinite and objects may hold code, so both are
        // rebuilt from their definitions like functions.
        V::Lazy(_) | V::Obj(_) => return false,
        V::Atom(atom) => {
            if clj_write_cell(bytes, cells, Rc::as_ptr(atom).cast(), b'a') {
                return clj_write_value(bytes, cells, &atom.borrow());
            }
        }
        V::Ref(reference) => {
            if clj_write_cell(bytes, cells, Rc::as_ptr(reference).cast(), b'R') {
                let state = reference.state.borrow();
                let watches = vecv(state.watches.iter().flat_map(|(key, watch)| [key.clone(), watch.clone()]).collect());
                return clj_write_value(bytes, cells, &state.latest().1)
                    && clj_write_value(bytes, cells, &state.validator)
                    && clj_write_value(bytes, cells, &watches);
            }
        }
        V::Fn(_) | V::Channel(_) => return false,
    }
    true
}

fn clj_read_word(bytes: &mut &[u8]) -> Option<[u8; 8]> {
    let (word, rest) = bytes.split_at_checked(8)?;
    *bytes = rest;
    word.try_into().ok()
}

fn clj_read_string(bytes: &mut &[u8]) -> Option<String> {
    let length = usize::try_from(u64::from_le_bytes(clj_read_word(bytes)?)).ok()?;
    let (text, rest) = bytes.split_at_checked(length)?;
    *bytes = rest;
    std::str::from_utf8(text).ok().map(str::to_owned)
}

fn clj_read_value(bytes: &mut &[u8], cells: &mut Vec<V>) -> Option<V> {
    let (&tag, rest) = bytes.split_first()?;
    *bytes = rest;
    Some(match tag {
        b'n' => V::Nil,
        b't' => V::Bool(true),
        b'f' => V::Bool(false),
        b'i' => V::Int(i64::from_le_bytes(clj_read_word(bytes)?)),
        b'd' => V::Float(f64::from_le_bytes(clj_read_word(bytes)?)),
        b'Q' => {
            let p = i64::from_le_bytes(clj_read_word(bytes)?);
            let q = i64::from_le_bytes(clj_read_word(bytes)?);
            if q <= 1 { return None; }
            ratio(i128::from(p), i128::from(q))
        }
        b'c' => V::Char(char::from_u32(u32::try_from(u64::from_le_bytes(clj_read_word(bytes)?)).ok()?)?),
        b's' => s(&clj_read_string(bytes)?),
        b'k' => kw(&clj_read_string(bytes)?),
        b'y' => sym(&clj_read_string(bytes)?),
        b'v' | b'l' | b'e' | b'm' => {
            let length = usize::try_from(u64::from_le_bytes(clj_read_word(bytes)?)).ok()?;
            let length = if tag == b'm' { length.checked_mul(2)? } else { length };
            if length > bytes.len() { return None; }
            let values = (0..length).map(|_| clj_read_value(bytes, cells)).collect::<Option<Vec<_>>>()?;
            match tag {
                b'v' => vecv(values),
                b'l' => listv(values),
                b'e' => setv(values),
                _ => mapv(values),
            }
        }
        b'a' => {
            let atom = Rc::new(RefCell::new(V::Nil));
            cells.push(V::Atom(atom.clone()));
            *atom.borrow_mut() = clj_read_value(bytes, cells)?;
            V::Atom(atom)
        }
        b'R' => {
            let reference = stm_new(V::Nil, V::Nil);
            cells.push(V::Ref(reference.clone()));
            let value = clj_read_value(bytes, cells)?;
            let validator = clj_read_value(bytes, cells)?;
            let V::Vector(watches) = clj_read_value(bytes, cells)? else { return None };
            if watches.len() % 2 != 0 {
                return None;
            }
            *reference.state.borrow_mut() = StmRefState {
                history: VecDeque::from([(0, value)]),
                validator,
                watches: Rc::new(watches.chunks_exact(2).map(|pair| (pair[0].clone(), pair[1].clone())).collect()),
            };
            V::Ref(reference)
        }
        b'r' => {
            let index = usize::try_from(u64::from_le_bytes(clj_read_word(bytes)?)).ok()?;
            cells.get(index)?.clone()
        }
        _ => return None,
    })
}

// ---- lazy sequences -------------------------------------------------------
// Functions that take sequences stay eager for vectors, lists, maps and sets,
// and become lazy when one of their sequence arguments is a lazy seq.

fn lazy_step(f: impl FnOnce() -> Option<(V, V)> + Send + Sync + 'static) -> V {
    V::Lazy(Rc::new(LazySeq { state: RefCell::new(LazyState::Pending(Box::new(f))) }))
}

fn cons_cell(first: V, rest: V) -> V {
    V::Lazy(Rc::new(LazySeq { state: RefCell::new(LazyState::Done(Some((first, rest)))) }))
}

fn force(l: &LazySeq) -> Option<(V, V)> {
    let me = std::thread::current().id();
    let pending = loop {
        let mut st = l.state.borrow_mut();
        match &*st {
            LazyState::Done(r) => return r.clone(),
            LazyState::Pending(_) => break std::mem::replace(&mut *st, LazyState::Realizing(me)),
            // A seq defined in terms of itself sees the unrealized part as empty.
            LazyState::Realizing(id) if *id == me => return None,
            // Another thread is realizing it: wait for the result.
            LazyState::Realizing(_) => {
                drop(st);
                std::thread::yield_now();
            }
        }
    };
    let LazyState::Pending(f) = pending else { unreachable!() };
    let r = f();
    *l.state.borrow_mut() = LazyState::Done(r.clone());
    r
}

fn slice_seq(xs: Rc<Vec<V>>, i: usize) -> V {
    if i >= xs.len() {
        return V::Nil;
    }
    lazy_step(move || slice_step(&xs, i))
}

fn slice_step(xs: &Rc<Vec<V>>, i: usize) -> Option<(V, V)> {
    xs.get(i).map(|x| (x.clone(), slice_seq(xs.clone(), i + 1)))
}

// One step of any seqable value: None when empty, else (first, rest).
pub fn seq_step(v: &V) -> Option<(V, V)> {
    match v {
        V::Nil => None,
        V::Lazy(l) => force(l),
        V::Obj(o) if o.kind == ObjKind::Eduction => seq_step(&eduction_sequence(o)),
        V::Vector(x) | V::List(x) => slice_step(x, 0),
        other => slice_step(&Rc::new(items(other)), 0),
    }
}

fn is_lazy(v: &V) -> bool {
    matches!(v, V::Lazy(_))
}

fn any_lazy(xs: &[V]) -> bool {
    xs.iter().any(is_lazy)
}

fn realize(v: &V) -> Vec<V> {
    let mut out = Vec::new();
    let mut cur = v.clone();
    while let Some((x, rest)) = seq_step(&cur) {
        out.push(x);
        cur = rest;
    }
    out
}

pub fn c_rt_lazy_seq(a: &[V]) -> V {
    let f = a[0].clone();
    lazy_step(move || seq_step(&call(&f, &[])))
}

fn lazy_take(n: i64, coll: V) -> V {
    lazy_step(move || {
        if n <= 0 {
            return None;
        }
        seq_step(&coll).map(|(x, rest)| (x, lazy_take(n - 1, rest)))
    })
}

fn lazy_drop(n: i64, coll: V) -> V {
    lazy_step(move || {
        let mut cur = coll;
        for _ in 0..n.max(0) {
            match seq_step(&cur) {
                Some((_, rest)) => cur = rest,
                None => return None,
            }
        }
        seq_step(&cur)
    })
}

fn lazy_take_while(f: V, coll: V) -> V {
    lazy_step(move || match seq_step(&coll) {
        Some((x, rest)) if truthy(&call(&f, &[x.clone()])) => Some((x, lazy_take_while(f, rest))),
        _ => None,
    })
}

fn lazy_drop_while(f: V, coll: V) -> V {
    lazy_step(move || {
        let mut cur = coll;
        loop {
            match seq_step(&cur) {
                Some((x, rest)) if truthy(&call(&f, &[x.clone()])) => cur = rest,
                Some(step) => return Some(step),
                None => return None,
            }
        }
    })
}

fn lazy_map(f: V, colls: Vec<V>) -> V {
    lazy_step(move || {
        let mut firsts = Vec::new();
        let mut rests = Vec::new();
        for c in &colls {
            let (x, rest) = seq_step(c)?;
            firsts.push(x);
            rests.push(rest);
        }
        Some((call(&f, &firsts), lazy_map(f, rests)))
    })
}

fn lazy_map_indexed(f: V, i: i64, coll: V) -> V {
    lazy_step(move || {
        let (x, rest) = seq_step(&coll)?;
        Some((call(&f, &[V::Int(i), x]), lazy_map_indexed(f, i + 1, rest)))
    })
}

// Keeps x when (f x) is truthy (keep_result=false) or keeps the non-nil
// result of (f x) (keep_result=true); `negate` flips the test for `remove`.
fn lazy_filter(f: V, coll: V, negate: bool, keep_result: bool) -> V {
    lazy_step(move || {
        let mut cur = coll;
        loop {
            let (x, rest) = seq_step(&cur)?;
            let r = call(&f, &[x.clone()]);
            if keep_result {
                if !matches!(r, V::Nil) {
                    return Some((r, lazy_filter(f, rest, negate, keep_result)));
                }
            } else if truthy(&r) != negate {
                return Some((x, lazy_filter(f, rest, negate, keep_result)));
            }
            cur = rest;
        }
    })
}

fn lazy_concat(colls: Vec<V>, i: usize, cur: V) -> V {
    lazy_step(move || {
        let mut i = i;
        let mut cur = cur;
        loop {
            if let Some((x, rest)) = seq_step(&cur) {
                return Some((x, lazy_concat(colls, i, rest)));
            }
            if i >= colls.len() {
                return None;
            }
            cur = colls[i].clone();
            i += 1;
        }
    })
}

fn lazy_mapcat(f: V, coll: V, cur: V) -> V {
    lazy_step(move || {
        let mut coll = coll;
        let mut cur = cur;
        loop {
            if let Some((x, rest)) = seq_step(&cur) {
                return Some((x, lazy_mapcat(f, coll, rest)));
            }
            let (x, more) = seq_step(&coll)?;
            cur = call(&f, &[x]);
            coll = more;
        }
    })
}

fn lazy_distinct(coll: V, seen: Rc<Vec<V>>) -> V {
    lazy_step(move || {
        let mut cur = coll;
        loop {
            let (x, rest) = seq_step(&cur)?;
            if !seen.iter().any(|y| eq(y, &x)) {
                let mut more = (*seen).clone();
                more.push(x.clone());
                return Some((x, lazy_distinct(rest, Rc::new(more))));
            }
            cur = rest;
        }
    })
}

fn lazy_partition(n: usize, step: usize, pad: Option<V>, coll: V) -> V {
    lazy_step(move || {
        let mut chunk = Vec::new();
        let mut cur = coll.clone();
        while chunk.len() < n {
            match seq_step(&cur) {
                Some((x, rest)) => {
                    chunk.push(x);
                    cur = rest;
                }
                None => break,
            }
        }
        if chunk.is_empty() {
            return None;
        }
        if chunk.len() < n {
            let pad = pad.as_ref()?;
            chunk.extend(realize(pad).into_iter().take(n - chunk.len()));
            return Some((listv(chunk), V::Nil));
        }
        let next = lazy_drop(step as i64, coll);
        Some((listv(chunk), lazy_partition(n, step, pad, next)))
    })
}

fn lazy_flatten(stack: Vec<V>) -> V {
    lazy_step(move || {
        let mut stack = stack;
        while let Some(top) = stack.pop() {
            if let Some((x, rest)) = seq_step(&top) {
                stack.push(rest);
                if matches!(x, V::Vector(_) | V::List(_) | V::Lazy(_)) {
                    stack.push(x);
                } else {
                    return Some((x, lazy_flatten(stack)));
                }
            }
        }
        None
    })
}

fn lazy_iterate(f: V, x: V) -> V {
    let x2 = x.clone();
    cons_cell(x, lazy_step(move || {
        let next = call(&f, &[x2]);
        seq_step(&lazy_iterate(f, next))
    }))
}

fn lazy_repeatedly(f: V) -> V {
    lazy_step(move || Some((call(&f, &[]), lazy_repeatedly(f))))
}

fn lazy_repeat(x: V) -> V {
    lazy_step(move || Some((x.clone(), lazy_repeat(x))))
}

fn lazy_range(start: i64, step: i64) -> V {
    lazy_step(move || Some((V::Int(start), lazy_range(start + step, step))))
}

fn lazy_cycle(coll: V, cur: V) -> V {
    lazy_step(move || match seq_step(&cur) {
        Some((x, rest)) => Some((x, lazy_cycle(coll, rest))),
        None => {
            let (x, rest) = seq_step(&coll)?;
            Some((x, lazy_cycle(coll, rest)))
        }
    })
}

pub fn c_iterate(a: &[V]) -> V {
    lazy_iterate(a[0].clone(), a[1].clone())
}

pub fn c_repeatedly(a: &[V]) -> V {
    if a.len() == 1 {
        return lazy_repeatedly(a[0].clone());
    }
    listv((0..to_i64(&a[0]).max(0)).map(|_| call(&a[1], &[])).collect())
}

pub fn c_repeat(a: &[V]) -> V {
    if a.len() == 1 {
        return lazy_repeat(a[0].clone());
    }
    listv((0..to_i64(&a[0]).max(0)).map(|_| a[1].clone()).collect())
}

pub fn c_cycle(a: &[V]) -> V {
    lazy_cycle(a[0].clone(), V::Nil)
}

pub fn c_realized_Q(a: &[V]) -> V {
    match &a[0] {
        V::Lazy(l) => V::Bool(matches!(&*l.state.borrow(), LazyState::Done(_))),
        V::Obj(o) if o.kind == ObjKind::Delay => match obj_field(o, "state") {
            V::Atom(c) => V::Bool(matches!(&*c.borrow(), V::Vector(xs) if truthy(&xs[0]))),
            _ => V::Bool(false),
        },
        V::Obj(o) if o.kind == ObjKind::Future => V::Bool(cell_state(&obj_field(o, "cell")).0 != "pending"),
        _ => V::Bool(true),
    }
}

pub fn c_doall(a: &[V]) -> V {
    let v = a.last().cloned().unwrap_or(V::Nil);
    realize(&v);
    v
}

pub fn c_dorun(a: &[V]) -> V {
    c_doall(a);
    V::Nil
}

// ---- objects: records, types, reify, exceptions ---------------------------

fn obj(kind: ObjKind, class: &str, fields: Vec<(V, V)>, basis: Vec<V>, methods: Vec<(Rc<str>, V)>) -> V {
    V::Obj(Rc::new(Obj {
        kind,
        class: Rc::from(class),
        fields: Rc::new(fields),
        basis: Rc::new(basis),
        methods: Rc::new(methods),
    }))
}

fn obj_field(o: &Obj, name: &str) -> V {
    o.fields
        .iter()
        .find(|(k, _)| matches!(k, V::Kw(n) if &**n == name))
        .map(|(_, v)| v.clone())
        .unwrap_or(V::Nil)
}

fn is_record(v: &V) -> bool {
    matches!(v, V::Obj(o) if o.kind == ObjKind::Record)
}

// Map entries of a map or a record, in order.
fn map_entries(v: &V) -> Option<Vec<(V, V)>> {
    match v {
        V::Map(m) => Some(m.iter().cloned().collect()),
        V::Obj(o) if o.kind == ObjKind::Record => Some((*o.fields).clone()),
        _ => None,
    }
}

fn with_fields(o: &Obj, fields: Vec<(V, V)>) -> V {
    V::Obj(Rc::new(Obj {
        kind: o.kind,
        class: o.class.clone(),
        fields: Rc::new(fields),
        basis: o.basis.clone(),
        methods: o.methods.clone(),
    }))
}

// An exception as Clojure prints it, without the JVM stack trace:
// #error {:cause "root message", :data {..}, :via [{:type T, :message m, :data d} ..]}
fn pr_error(o: &Obj) -> String {
    let field = |e: &Obj, name: &str| -> Option<String> {
        let v = obj_field(e, name);
        if matches!(v, V::Nil) { None } else { Some(pr(&v, true)) }
    };
    let mut via = Vec::new();
    let mut cur: Option<Rc<Obj>> = None;
    let mut root_msg;
    let mut root_data;
    loop {
        let e: &Obj = cur.as_deref().unwrap_or(o);
        let mut entry = vec![format!(":type {}", e.class), format!(":message {}", field(e, "message").unwrap_or("nil".into()))];
        if let Some(d) = field(e, "data") {
            entry.push(format!(":data {}", d));
        }
        via.push(format!("{{{}}}", entry.join(", ")));
        root_msg = field(e, "message");
        root_data = field(e, "data");
        match obj_field(e, "cause") {
            V::Obj(c) if c.kind == ObjKind::Exception => cur = Some(c),
            _ => break,
        }
    }
    let mut parts = vec![format!(":cause {}", root_msg.unwrap_or("nil".into()))];
    if let Some(d) = root_data {
        parts.push(format!(":data {}", d));
    }
    parts.push(format!(":via [{}]", via.join(" ")));
    format!("#error {{{}}}", parts.join(", "))
}

fn pr_obj(o: &Obj, readably: bool) -> String {
    match o.kind {
        ObjKind::Record => {
            let parts: Vec<String> = o
                .fields
                .iter()
                .map(|(k, v)| format!("{} {}", pr(k, true), pr(v, true)))
                .collect();
            format!("#{}{{{}}}", o.class, parts.join(", "))
        }
        ObjKind::Exception if readably => pr_error(o),
        ObjKind::Exception => {
            let msg = obj_field(o, "message");
            let data = obj_field(o, "data");
            let mut out = o.class.to_string();
            if !matches!(msg, V::Nil) {
                out = format!("{}: {}", out, disp(&msg));
            }
            if !matches!(data, V::Nil) {
                out = format!("{} {}", out, pr(&data, true));
            }
            out
        }
        ObjKind::Reduced => format!("#reduced[{}]", pr(&obj_field(o, "val"), readably)),
        ObjKind::Regex => {
            let src = disp(&obj_field(o, "source"));
            if readably { format!("#\"{}\"", src) } else { src }
        }
        _ => format!("#object[{}]", o.class),
    }
}

// (rt-record "ns.Rect" [:w :h] [w h]) and (rt-record "ns.Rect" [:w :h] m)
pub fn c_rt_record(a: &[V]) -> V {
    let class = disp(&a[0]);
    let basis = items(&a[1]);
    let mut fields: Vec<(V, V)> = Vec::new();
    match &a[2] {
        V::Vector(vals) => {
            for (k, v) in basis.iter().zip(vals.iter()) {
                fields.push((k.clone(), v.clone()));
            }
        }
        m => {
            let entries = map_entries(m).unwrap_or_default();
            for k in &basis {
                let v = entries.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone());
                fields.push((k.clone(), v.unwrap_or(V::Nil)));
            }
            for (k, v) in entries {
                if !basis.iter().any(|b| eq(b, &k)) {
                    fields.push((k, v));
                }
            }
        }
    }
    obj(ObjKind::Record, &class, fields, basis, Vec::new())
}

// (rt-deftype "ns.Pt" [:x :y] [x y])
pub fn c_rt_deftype(a: &[V]) -> V {
    let basis = items(&a[1]);
    let fields = basis.iter().cloned().zip(items(&a[2]).into_iter().map(|v| c_atom(&[v]))).collect();
    obj(ObjKind::Deftype, &disp(&a[0]), fields, basis, Vec::new())
}

// The cell holding a deftype field, for set! in its methods.
pub fn c_rt_field_cell(a: &[V]) -> V {
    match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Deftype => {
            o.fields.iter().find(|(k, _)| eq(k, &a[1])).map_or(V::Nil, |(_, c)| c.clone())
        }
        _ => V::Nil,
    }
}

// (set! (.-field obj) v)
pub fn c_rt_set_field_B(a: &[V]) -> V {
    match c_rt_field_cell(&a[..2]) {
        V::Atom(c) => {
            *c.borrow_mut() = a[2].clone();
            a[2].clone()
        }
        _ => fail(&format!("set!: no mutable field {} in {}", disp(&a[1]), pr(&a[0], true))),
    }
}

// (extend Type Proto {:method f ...}), registered per method name.
pub fn c_rt_extend_map_B(a: &[V]) -> V {
    let class = disp(&a[0]);
    if let V::Map(m) = &a[1] {
        for (k, f) in m.iter() {
            c_rt_extend_B(&[s(&class), s(&disp(&c_name(&[k.clone()]))), f.clone()]);
        }
    }
    V::Nil
}

// (rt-reify ["area" f "scale" g])
pub fn c_rt_reify(a: &[V]) -> V {
    let xs = items(&a[0]);
    let methods = xs.chunks(2).map(|c| (Rc::from(disp(&c[0]).as_str()), c[1].clone())).collect();
    obj(ObjKind::Reify, "reify", Vec::new(), Vec::new(), methods)
}

pub fn c_record_Q(a: &[V]) -> V {
    V::Bool(is_record(&a[0]))
}

pub fn c_instance_Q(a: &[V]) -> V {
    let class = disp(&a[0]);
    V::Bool(type_keys(&a[1]).iter().any(|k| *k == class))
}

// ---- protocols ------------------------------------------------------------

// (method name, type key) -> implementation
static IMPLS: Global<std::collections::HashMap<(String, String), V>> =
    Global::new(|| RefCell::new(std::collections::HashMap::new()));

// Names a value answers to when dispatching protocol methods, most specific first.
fn type_keys(v: &V) -> Vec<String> {
    let names: Vec<&str> = match v {
        V::Nil => return vec!["nil".into(), "Null".into()],
        V::Bool(_) => vec!["bool", "Boolean"],
        V::Int(_) => vec!["int", "Integer", "Long", "num", "Number"],
        V::Float(_) => vec!["double", "Double", "num", "Number"],
        V::Ratio(..) => vec!["ratio", "num", "Number"],
        V::Char(_) => vec!["Character", "char"],
        V::Str(_) => vec!["String", "string"],
        V::Kw(_) => vec!["Keyword"],
        V::Sym(_) => vec!["Symbol"],
        V::Vector(_) => vec!["PersistentVector", "IPersistentVector", "Vector", "List", "Sequential"],
        V::List(_) => vec!["PersistentList", "IPersistentList", "ISeq", "Sequential"],
        V::Lazy(_) => vec!["LazySeq", "ISeq", "Sequential"],
        V::Map(_) => vec!["PersistentHashMap", "IPersistentMap", "Map"],
        V::Set(_) => vec!["PersistentHashSet", "IPersistentSet", "Set"],
        V::Fn(_) => vec!["Fn", "IFn", "Function"],
        V::Atom(_) => vec!["Atom"],
        V::Channel(_) => vec!["Channel"],
        V::Ref(_) => vec!["Ref", "ARef", "IRef", "IDeref"],
        V::Obj(o) => {
            let short = o.class.rsplit('.').next().unwrap_or(&o.class).to_string();
            let mut out = vec![o.class.to_string()];
            if short != *o.class {
                out.push(short);
            }
            if o.kind == ObjKind::Record {
                out.push("IPersistentMap".into());
            }
            if o.kind == ObjKind::Exception {
                out.push("Exception".into());
            }
            out.push("Object".into());
            out.push("default".into());
            return out;
        }
    };
    let mut out: Vec<String> = names.into_iter().map(String::from).collect();
    out.push("Object".into());
    out.push("default".into());
    out
}

fn find_impl(method: &str, v: &V) -> Option<V> {
    if let V::Obj(o) = v {
        if let Some((_, f)) = o.methods.iter().find(|(n, _)| &**n == method) {
            return Some(f.clone());
        }
    }
    IMPLS.with(|t| {
        let t = t.borrow();
        type_keys(v)
            .into_iter()
            .find_map(|k| t.get(&(method.to_string(), k)).cloned())
    })
}

// (rt-protocol "Shape" ["area" "scale"])
pub fn c_rt_protocol(a: &[V]) -> V {
    obj(
        ObjKind::Protocol,
        &disp(&a[0]),
        vec![(kw("methods"), a[1].clone())],
        Vec::new(),
        Vec::new(),
    )
}

// (rt-extend! "String" "area" f)
pub fn c_rt_extend_B(a: &[V]) -> V {
    IMPLS.with(|t| t.borrow_mut().insert((disp(&a[1]), disp(&a[0])), a[2].clone()));
    V::Nil
}

// (rt-dispatch "Shape" "area" args)
pub fn c_rt_dispatch(a: &[V]) -> V {
    let method = disp(&a[1]);
    let args = items(&a[2]);
    let target = args.first().cloned().unwrap_or(V::Nil);
    match find_impl(&method, &target) {
        Some(f) => call(&f, &args),
        None => fail(&format!(
            "No implementation of method: {} of protocol: {} found for: {}",
            method,
            disp(&a[0]),
            type_keys(&target)[0]
        )),
    }
}

pub fn c_satisfies_Q(a: &[V]) -> V {
    let V::Obj(p) = &a[0] else { return V::Bool(false) };
    let methods = items(&obj_field(p, "methods"));
    V::Bool(methods.iter().any(|m| find_impl(&disp(m), &a[1]).is_some()))
}

pub fn c_extends_Q(a: &[V]) -> V {
    c_satisfies_Q(a)
}

// ---- multimethods and hierarchies -----------------------------------------

static MULTI: Global<std::collections::HashMap<String, Vec<(V, V)>>> =
    Global::new(|| RefCell::new(std::collections::HashMap::new()));
static HIERARCHY: Global<Vec<(V, V)>> = Global::new(|| RefCell::new(Vec::new()));

fn isa(child: &V, parent: &V) -> bool {
    if eq(child, parent) {
        return true;
    }
    if let (V::Vector(xs), V::Vector(ys)) = (child, parent) {
        return xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| isa(x, y));
    }
    let parents: Vec<V> = HIERARCHY.with(|h| {
        h.borrow().iter().filter(|(c, _)| eq(c, child)).map(|(_, p)| p.clone()).collect()
    });
    parents.iter().any(|p| isa(p, parent))
}

pub fn c_derive(a: &[V]) -> V {
    HIERARCHY.with(|h| h.borrow_mut().push((a[0].clone(), a[1].clone())));
    V::Nil
}

pub fn c_isa_Q(a: &[V]) -> V {
    V::Bool(isa(&a[0], &a[1]))
}

pub fn c_parents(a: &[V]) -> V {
    let ps: Vec<V> = HIERARCHY.with(|h| {
        h.borrow().iter().filter(|(c, _)| eq(c, &a[0])).map(|(_, p)| p.clone()).collect()
    });
    if ps.is_empty() { V::Nil } else { setv(ps) }
}

pub fn c_ancestors(a: &[V]) -> V {
    let mut out: Vec<V> = Vec::new();
    let mut todo = vec![a[0].clone()];
    while let Some(x) = todo.pop() {
        for p in items(&c_parents(&[x])) {
            if !out.iter().any(|y| eq(y, &p)) {
                out.push(p.clone());
                todo.push(p);
            }
        }
    }
    if out.is_empty() { V::Nil } else { setv(out) }
}

struct MultiDispatch {
    name: String,
    dispatch: V,
    default: V,
}

type MultiFnRef = std::sync::Weak<dyn Fn(&[V]) -> V + Send + Sync>;

static MULTI_DISPATCH: Global<Vec<(MultiFnRef, Rc<MultiDispatch>)>> =
    Global::new(|| RefCell::new(Vec::new()));

impl MultiDispatch {
    fn methods(&self) -> Vec<(V, V)> {
        MULTI.with(|m| m.borrow().get(&self.name).cloned().unwrap_or_default())
    }

    fn method(&self, value: &V) -> Option<V> {
        let methods = self.methods();
        methods.iter()
            .find(|(k, _)| eq(k, value))
            .or_else(|| methods.iter().find(|(k, _)| isa(value, k)))
            .or_else(|| methods.iter().find(|(k, _)| eq(k, &self.default)))
            .map(|(_, f)| f.clone())
    }
}

fn multi_dispatch(value: &V) -> Rc<MultiDispatch> {
    if let V::Fn(f) = value {
        if let Some(dispatch) = MULTI_DISPATCH.with(|table| {
            let key = Rc::downgrade(f);
            table.borrow().iter().find(|(function, _)| function.ptr_eq(&key))
                .map(|(_, dispatch)| dispatch.clone())
        }) {
            return dispatch;
        }
    }
    fail("multi-spec requires a multimethod")
}

// (rt-multi "ns/name" dispatch-fn default-value)
pub fn c_rt_multi(a: &[V]) -> V {
    let multi = Rc::new(MultiDispatch {
        name: disp(&a[0]),
        dispatch: a[1].clone(),
        default: a.get(2).cloned().unwrap_or_else(|| kw("default")),
    });
    MULTI.with(|m| {
        m.borrow_mut().entry(multi.name.clone()).or_default();
    });
    let dispatch = multi.clone();
    let function = fnv(move |args: &[V]| {
        let dv = call(&dispatch.dispatch, args);
        match dispatch.method(&dv) {
            Some(f) => call(&f, args),
            None => fail(&format!(
                "No method in multimethod '{}' for dispatch value: {}",
                dispatch.name,
                pr(&dv, true)
            )),
        }
    });
    if let V::Fn(f) = &function {
        MULTI_DISPATCH.with(|table| {
            let mut table = table.borrow_mut();
            table.retain(|(function, _)| function.strong_count() > 0);
            table.push((Rc::downgrade(f), multi));
        });
    }
    function
}

// (rt-defmethod! "ns/name" dispatch-value f)
pub fn c_rt_defmethod_B(a: &[V]) -> V {
    let name = disp(&a[0]);
    MULTI.with(|m| {
        let mut m = m.borrow_mut();
        let methods = m.entry(name).or_default();
        match methods.iter().position(|(k, _)| eq(k, &a[1])) {
            Some(i) => methods[i].1 = a[2].clone(),
            None => methods.push((a[1].clone(), a[2].clone())),
        }
    });
    V::Nil
}

// ---- exceptions -------------------------------------------------------------

fn exception(class: &str, message: V, data: V, cause: V) -> V {
    obj(
        ObjKind::Exception,
        class,
        vec![(kw("message"), message), (kw("data"), data), (kw("cause"), cause)],
        Vec::new(),
        Vec::new(),
    )
}

pub fn c_ex_info(a: &[V]) -> V {
    exception(
        "ExceptionInfo",
        a[0].clone(),
        a.get(1).cloned().unwrap_or(V::Nil),
        a.get(2).cloned().unwrap_or(V::Nil),
    )
}

pub fn c_ex_message(a: &[V]) -> V {
    match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Exception => obj_field(o, "message"),
        V::Str(_) => a[0].clone(),
        _ => V::Nil,
    }
}

pub fn c_ex_data(a: &[V]) -> V {
    match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Exception => obj_field(o, "data"),
        _ => V::Nil,
    }
}

pub fn c_ex_cause(a: &[V]) -> V {
    match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Exception => obj_field(o, "cause"),
        _ => V::Nil,
    }
}

// Exception classes that catch every thrown value.
const CATCH_ALL: &[&str] = &[
    ":default", "default", "Object", "Throwable", "Exception", "Error", "dynamic",
    "js/Error", "RuntimeException",
];

// (rt-catches? ex "Type")
pub fn c_rt_catches_Q(a: &[V]) -> V {
    let class = disp(&a[1]);
    if CATCH_ALL.contains(&class.as_str()) {
        return V::Bool(true);
    }
    V::Bool(match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Exception => {
            *o.class == *class || o.class.rsplit('.').next() == Some(class.as_str())
        }
        V::Obj(_) => type_keys(&a[0]).contains(&class),
        // Runtime errors are thrown as strings; any exception type catches them.
        _ => class != "ExceptionInfo",
    })
}

// ---- interop ------------------------------------------------------------------

// (rt-new "Exception" args...) for `(Exception. ...)` and `(new Exception ...)`.
pub fn c_rt_new(a: &[V]) -> V {
    let class = disp(&a[0]);
    let args = &a[1..];
    match class.as_str() {
        "StringBuffer" | "StringBuilder" => c_atom(&[s(&args.iter().map(disp).collect::<String>())]),
        "Date" => {
            let ms = args.first().map_or_else(now_millis, to_i64);
            date(&class, ms)
        }
        "Random" => {
            let seed = args.first().map_or_else(|| now_nanos() as i64, to_i64) as u64;
            let state = c_atom(&[V::Int((seed ^ 0x5DEE_CE66_D) as i64 | 1)]);
            obj(ObjKind::Type, "Random", vec![(kw("state"), state)], Vec::new(), Vec::new())
        }
        "ArrayList" | "LinkedList" | "Vector" | "ArrayDeque" => {
            c_atom(&[vecv(args.first().map(items).unwrap_or_default())])
        }
        "HashMap" | "LinkedHashMap" | "TreeMap" => {
            let init = args.first().filter(|m| matches!(m, V::Map(_))).cloned().unwrap_or_else(|| mapv(Vec::new()));
            c_atom(&[if class == "TreeMap" { sorted_map_of(V::Nil, &items(&init).iter().flat_map(items).collect::<Vec<_>>()) } else { init }])
        }
        "HashSet" | "LinkedHashSet" | "TreeSet" => {
            let xs = args.first().map(items).unwrap_or_default();
            c_atom(&[if class == "TreeSet" { c_sorted_set(&xs) } else { setv(xs) }])
        }
        "Object" => obj(ObjKind::Type, "Object", Vec::new(), Vec::new(), Vec::new()),
        "Pattern" => c_re_pattern(args),
        _ => exception(
            &class,
            args.first().cloned().unwrap_or(V::Nil),
            V::Nil,
            args.get(1).cloned().unwrap_or(V::Nil),
        ),
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn date(class: &str, ms: i64) -> V {
    obj(ObjKind::Type, class, vec![(kw("ms"), V::Int(ms))], Vec::new(), Vec::new())
}

// Civil date (year, month, day, hour, minute, second, ms) in UTC from epoch
// milliseconds.
fn civil(ms: i64) -> (i64, i64, i64, i64, i64, i64, i64) {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d, rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000)
}

fn iso_date(ms: i64) -> String {
    let (y, mo, d, h, mi, sec, milli) = civil(ms);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", y, mo, d, h, mi, sec, milli)
}

fn random_next(o: &Obj) -> u64 {
    let V::Atom(c) = obj_field(o, "state") else { return 0 };
    let mut x = to_i64(&c.borrow()) as u64;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *c.borrow_mut() = V::Int(x as i64);
    x
}

// Methods of the emulated classes (Date, Instant, Random, ...).
fn class_method(o: &Obj, method: &str, args: &[V]) -> Option<V> {
    let ms = || to_i64(&obj_field(o, "ms"));
    let arg_ms = |i: usize| match args.get(i) {
        Some(V::Obj(x)) => to_i64(&obj_field(x, "ms")),
        Some(v) => to_i64(v),
        None => 0,
    };
    Some(match (&*o.class, method) {
        ("Date" | "Instant", "getTime") => V::Int(ms()),
        ("Date" | "Instant", "toString" | "toInstant") => s(&iso_date(ms())),
        ("Date" | "Instant", "before" | "isBefore") => V::Bool(ms() < arg_ms(0)),
        ("Date" | "Instant", "after" | "isAfter") => V::Bool(ms() > arg_ms(0)),
        ("Date" | "Instant", "compareTo") => V::Int((ms() - arg_ms(0)).signum()),
        ("Date" | "Instant", "equals") => V::Bool(ms() == arg_ms(0)),
        ("Date" | "Instant", m) if matches!(m, "year" | "month" | "day" | "hour" | "minute" | "second" | "millisecond" | "getYear") => {
            let (y, mo, d, h, mi, sec, milli) = civil(ms());
            V::Int(match m {
                "year" => y,
                "getYear" => y - 1900,
                "month" => mo,
                "day" => d,
                "hour" => h,
                "minute" => mi,
                "second" => sec,
                _ => milli,
            })
        }
        ("Random", "nextInt") => match args.first() {
            Some(n) => V::Int((random_next(o) % to_i64(n).max(1) as u64) as i64),
            None => V::Int(random_next(o) as i32 as i64),
        },
        ("Random", "nextLong") => V::Int(random_next(o) as i64),
        ("Random", "nextDouble") => V::Float((random_next(o) >> 11) as f64 / (1u64 << 53) as f64),
        ("Random", "nextBool" | "nextBoolean") => V::Bool(random_next(o) & 1 == 1),
        ("Object", "toString") => s(&format!("java.lang.Object@{:x}", o as *const Obj as usize & 0xffffff)),
        (_, "hashCode") => V::Int(o as *const Obj as usize as i64 & 0x7fff_ffff),
        (_, "getClass") => s(&o.class),
        _ => return None,
    })
}

fn java_format(fmt: &str, args: &[V]) -> String {
    let cs: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut n = 0;
    while i < cs.len() {
        if cs[i] != '%' || i + 1 >= cs.len() {
            out.push(cs[i]);
            i += 1;
            continue;
        }
        // %[flags][width][.precision]conversion
        let mut j = i + 1;
        let mut spec = String::new();
        while j < cs.len() && "-0+ ,#.0123456789".contains(cs[j]) {
            spec.push(cs[j]);
            j += 1;
        }
        let Some(&conv) = cs.get(j) else { break };
        let left = spec.contains('-');
        let zero = spec.starts_with('0') || spec.starts_with("-0");
        let (w, p) = match spec.trim_start_matches(['-', '0', '+', ' ', ',', '#']).split_once('.') {
            Some((w, p)) => (w.parse::<usize>().unwrap_or(0), p.parse::<usize>().ok()),
            None => (spec.trim_start_matches(['-', '0', '+', ' ', ',', '#']).parse::<usize>().unwrap_or(0), None),
        };
        let arg = args.get(n).cloned().unwrap_or(V::Nil);
        let body = match conv {
            '%' => "%".to_string(),
            'n' => "\n".to_string(),
            'd' => {
                n += 1;
                let v = to_i64(&arg);
                if spec.contains('+') && v >= 0 { format!("+{}", v) } else { v.to_string() }
            }
            'f' | 'e' => {
                n += 1;
                let prec = p.unwrap_or(6);
                if conv == 'f' { format!("{:.*}", prec, num(&arg)) } else { format!("{:.*e}", prec, num(&arg)) }
            }
            'x' | 'X' => {
                n += 1;
                let h = format!("{:x}", to_i64(&arg));
                if conv == 'X' { h.to_uppercase() } else { h }
            }
            'o' => {
                n += 1;
                format!("{:o}", to_i64(&arg))
            }
            'b' => {
                n += 1;
                truthy(&arg).to_string()
            }
            'c' => {
                n += 1;
                disp(&arg)
            }
            _ => {
                n += 1;
                let t = disp(&arg);
                match p {
                    Some(p) => t.chars().take(p).collect(),
                    None => t,
                }
            }
        };
        let len = body.chars().count();
        if len < w {
            let pad = w - len;
            if left {
                out.push_str(&body);
                out.push_str(&" ".repeat(pad));
            } else if zero && conv != 's' {
                let (sign, digits) = if body.starts_with(['-', '+']) { body.split_at(1) } else { ("", body.as_str()) };
                out.push_str(sign);
                out.push_str(&"0".repeat(pad));
                out.push_str(digits);
            } else {
                out.push_str(&" ".repeat(pad));
                out.push_str(&body);
            }
        } else {
            out.push_str(&body);
        }
        i = j + 1;
    }
    out
}

pub fn c_format(a: &[V]) -> V {
    s(&java_format(&disp(&a[0]), &a[1..]))
}

// (rt-static-field "Math/PI")
pub fn c_rt_static_field(a: &[V]) -> V {
    let name = disp(&a[0]);
    let member = name.split_once('/').map_or(name.as_str(), |(_, m)| m);
    match member {
        "PI" | "pi" => V::Float(std::f64::consts::PI),
        "E" | "e" => V::Float(std::f64::consts::E),
        "MAX_VALUE" if name.starts_with("Integer") => V::Int(i32::MAX as i64),
        "MIN_VALUE" if name.starts_with("Integer") => V::Int(i32::MIN as i64),
        "MAX_VALUE" if name.starts_with("Double") => V::Float(f64::MAX),
        "MIN_VALUE" if name.starts_with("Double") => V::Float(f64::MIN_POSITIVE),
        "MAX_VALUE" => V::Int(i64::MAX),
        "MIN_VALUE" => V::Int(i64::MIN),
        "POSITIVE_INFINITY" | "infinity" => V::Float(f64::INFINITY),
        "NEGATIVE_INFINITY" | "negativeInfinity" => V::Float(f64::NEG_INFINITY),
        "NaN" | "nan" => V::Float(f64::NAN),
        "out" | "err" if name.starts_with("System") => s(member),
        "separator" => s("/"),
        _ if member.contains('.') => s(member),
        _ => fail(&format!("interop field '{}' is not supported", name)),
    }
}

// (rt-static "Math/sqrt" args...)
pub fn c_rt_static(a: &[V]) -> V {
    let name = disp(&a[0]);
    let args = &a[1..];
    match name.as_str() {
        "Math/sqrt" | "math/sqrt" => math_sqrt(args),
        "Math/pow" => math_pow(args),
        "Math/abs" => c_abs(args),
        "Math/floor" => V::Float(num(&args[0]).floor()),
        "Math/ceil" => V::Float(num(&args[0]).ceil()),
        "Math/round" => V::Int(num(&args[0]).round() as i64),
        "Integer/parseInt" | "Long/parseLong" => c_parse_long(args),
        "Double/parseDouble" => c_parse_double(args),
        "String/valueOf" | "Integer/toString" | "Long/toString" | "Double/toString" => match args.get(1) {
            Some(radix) => s(&to_radix(to_i64(&args[0]), to_i64(radix) as u32)),
            None => s(&disp(&args[0])),
        },
        "String/join" => str_join(&[args[0].clone(), if args.len() == 2 && !matches!(args[1], V::Str(_)) { args[1].clone() } else { vecv(args[1..].to_vec()) }]),
        "String/format" => c_format(args),
        "Integer/toBinaryString" | "Long/toBinaryString" => s(&format!("{:b}", to_i64(&args[0]))),
        "Integer/toHexString" | "Long/toHexString" => s(&format!("{:x}", to_i64(&args[0]))),
        "Integer/toOctalString" | "Long/toOctalString" => s(&format!("{:o}", to_i64(&args[0]))),
        "Integer/valueOf" | "Long/valueOf" => match &args[0] {
            V::Str(_) => c_parse_long(args),
            other => V::Int(to_i64(other)),
        },
        "Boolean/parseBoolean" => V::Bool(disp(&args[0]).eq_ignore_ascii_case("true")),
        "Character/isDigit" => V::Bool(char_arg(&args[0]).is_ascii_digit()),
        "Character/isLetter" => V::Bool(char_arg(&args[0]).is_alphabetic()),
        "Character/isLetterOrDigit" => V::Bool(char_arg(&args[0]).is_alphanumeric()),
        "Character/isWhitespace" => V::Bool(char_arg(&args[0]).is_whitespace()),
        "Character/isUpperCase" => V::Bool(char_arg(&args[0]).is_uppercase()),
        "Character/isLowerCase" => V::Bool(char_arg(&args[0]).is_lowercase()),
        "Character/toUpperCase" => V::Char(char_arg(&args[0]).to_uppercase().next().unwrap_or(' ')),
        "Character/toLowerCase" => V::Char(char_arg(&args[0]).to_lowercase().next().unwrap_or(' ')),
        "Character/getNumericValue" => V::Int(char_arg(&args[0]).to_digit(36).map_or(-1, |d| d as i64)),
        "Math/max" => c_max(args),
        "Math/min" => c_min(args),
        "Math/sin" => V::Float(num(&args[0]).sin()),
        "Math/cos" => V::Float(num(&args[0]).cos()),
        "Math/tan" => V::Float(num(&args[0]).tan()),
        "Math/atan" => V::Float(num(&args[0]).atan()),
        "Math/atan2" => V::Float(num(&args[0]).atan2(num(&args[1]))),
        "Math/log" => V::Float(num(&args[0]).ln()),
        "Math/log10" => V::Float(num(&args[0]).log10()),
        "Math/exp" => V::Float(num(&args[0]).exp()),
        "Math/signum" => V::Float(num(&args[0]).signum()),
        "Math/hypot" => V::Float(num(&args[0]).hypot(num(&args[1]))),
        "Math/cbrt" => V::Float(num(&args[0]).cbrt()),
        "Math/random" => c_rand(&[]),
        "Math/floorDiv" => V::Int(to_i64(&args[0]).div_euclid(to_i64(&args[1]))),
        "Math/floorMod" => V::Int(to_i64(&args[0]).rem_euclid(to_i64(&args[1]))),
        "System/getenv" => match args.first() {
            Some(k) => std::env::var(disp(k)).map_or(V::Nil, |v| s(&v)),
            None => mapv(std::env::vars().flat_map(|(k, v)| [s(&k), s(&v)]).collect()),
        },
        "System/getProperty" => match disp(&args[0]).as_str() {
            "user.dir" => std::env::current_dir().map_or(V::Nil, |d| s(&d.display().to_string())),
            "line.separator" => s("\n"),
            "os.name" => s(std::env::consts::OS),
            _ => args.get(1).cloned().unwrap_or(V::Nil),
        },
        "System/exit" => c_exit(args),
        "System/nanoTime" => V::Int(now_nanos() as i64),
        "Thread/sleep" => {
            std::thread::sleep(std::time::Duration::from_millis(to_i64(&args[0]).max(0) as u64));
            V::Nil
        }
        "Instant/now" => date("Instant", now_millis()),
        "Instant/ofEpochMilli" => date("Instant", to_i64(&args[0])),
        "Instant/parse" => date("Instant", parse_iso(&disp(&args[0]))),
        "UUID/randomUUID" => {
            let a = now_nanos() as u64 ^ (c_rand(&[]).to_bits_hash());
            let b = a.rotate_left(29) ^ 0x9E37_79B9_7F4A_7C15;
            s(&format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, (b >> 48) & 0x3fff | 0x8000, b & 0xffff_ffff_ffff))
        }
        "Objects/equals" => V::Bool(eq(&args[0], &args[1])),
        "Objects/hash" => c_hash(&[vecv(args.to_vec())]),
        "Arrays/asList" | "List/of" => vecv(if args.len() == 1 { items(&args[0]) } else { args.to_vec() }),
        "Collections/sort" => {
            if let V::Atom(c) = &args[0] {
                let sorted = c_vec(&[c_sort(&[c.borrow().clone()])]);
                *c.borrow_mut() = sorted;
            }
            V::Nil
        }
        "System/currentTimeMillis" => V::Int(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        ),
        // (Integer/MAX_VALUE) reads a field.
        _ if args.is_empty() => c_rt_static_field(&a[..1]),
        _ => fail(&format!("interop '{}' is not supported", name)),
    }
}

fn char_arg(v: &V) -> char {
    match v {
        V::Char(c) => *c,
        V::Int(i) => char::from_u32(*i as u32).unwrap_or('\0'),
        other => disp(other).chars().next().unwrap_or('\0'),
    }
}

fn to_radix(mut n: i64, radix: u32) -> String {
    if !(2..=36).contains(&radix) || n == 0 {
        return n.to_string();
    }
    let neg = n < 0;
    let mut out = Vec::new();
    while n != 0 {
        out.push(std::char::from_digit((n % radix as i64).unsigned_abs() as u32, radix).unwrap());
        n /= radix as i64;
    }
    if neg {
        out.push('-');
    }
    out.iter().rev().collect()
}

trait BitsHash {
    fn to_bits_hash(&self) -> u64;
}

impl BitsHash for V {
    fn to_bits_hash(&self) -> u64 {
        match self {
            V::Float(f) => f.to_bits(),
            other => hash_key(other),
        }
    }
}

// "2024-01-15", "2024-01-15T10:30:00Z" or with milliseconds, as UTC.
fn parse_iso(t: &str) -> i64 {
    let digits: Vec<i64> = t
        .split(|c: char| !c.is_ascii_digit())
        .filter(|x| !x.is_empty())
        .map(|x| x.parse().unwrap_or(0))
        .collect();
    let get = |i: usize| digits.get(i).copied().unwrap_or(0);
    let (y, m, d) = (get(0), get(1).max(1), get(2).max(1));
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400_000 + get(3) * 3_600_000 + get(4) * 60_000 + get(5) * 1000 + get(6)
}

// (rt-invoke "method" target args...) for `(.method target args...)`.
pub fn c_rt_invoke(a: &[V]) -> V {
    let method = disp(&a[0]);
    let target = &a[1];
    let args = &a[2..];
    if let Some(field) = method.strip_prefix('-') {
        if let V::Obj(o) = target {
            if o.kind == ObjKind::Type {
                if let Some(r) = class_method(o, field, args) {
                    return r;
                }
            }
        }
        return c_get(&[target.clone(), kw(field)]);
    }
    if method == "close" {
        return V::Nil;
    }
    if let V::Obj(o) = target {
        if let Some((_, f)) = o.methods.iter().find(|(n, _)| **n == *method) {
            let mut all = vec![target.clone()];
            all.extend_from_slice(args);
            return call(f, &all);
        }
        if let Some(f) = find_impl(&method, target) {
            let mut all = vec![target.clone()];
            all.extend_from_slice(args);
            return call(&f, &all);
        }
        if args.is_empty() && o.fields.iter().any(|(k, _)| matches!(k, V::Kw(n) if **n == *method)) {
            return get_in(target, &kw(&method)).unwrap_or(V::Nil);
        }
        if let Some(r) = class_method(o, &method, args) {
            return r;
        }
        if method == "toString" {
            return s(&disp(target));
        }
        if method == "getMessage" {
            return c_ex_message(&[target.clone()]);
        }
    }
    let arg = |i: usize| args.get(i).cloned().unwrap_or(V::Nil);
    match (method.as_str(), target) {
        ("toString", V::Atom(c)) => s(&disp(&c.borrow())),
        ("toString", _) => s(&disp(target)),
        ("trim", V::Str(_)) => str_trim(&[target.clone()]),
        ("toUpperCase", V::Str(_)) => str_upper_case(&[target.clone()]),
        ("toLowerCase", V::Str(_)) => str_lower_case(&[target.clone()]),
        ("length", V::Str(st)) => V::Int(st.chars().count() as i64),
        ("isEmpty", _) => c_empty_Q(&[target.clone()]),
        ("contains" | "includes", V::Str(_)) => str_includes_Q(&[target.clone(), arg(0)]),
        ("startsWith", V::Str(_)) => str_starts_with_Q(&[target.clone(), arg(0)]),
        ("endsWith", V::Str(_)) => str_ends_with_Q(&[target.clone(), arg(0)]),
        ("split", V::Str(_)) => vecv(items(&str_split(&[target.clone(), arg(0)]))),
        ("substring", V::Str(_)) => c_subs(&[target.clone(), arg(0)]
            .into_iter()
            .chain(args.get(1).cloned())
            .collect::<Vec<_>>()),
        ("indexOf", V::Str(st)) => {
            let needle = disp(&arg(0));
            match st.find(needle.as_str()) {
                Some(i) => V::Int(st[..i].chars().count() as i64),
                None => V::Int(-1),
            }
        }
        ("replaceAll", V::Str(_)) => {
            str_replace(&[target.clone(), if is_regex(&arg(0)) { arg(0) } else { c_re_pattern(&[arg(0)]) }, arg(1)])
        }
        ("replace", V::Str(_)) => str_replace(&[target.clone(), s(&disp(&arg(0))), s(&disp(&arg(1)))]),
        ("replaceFirst", V::Str(_)) => {
            str_replace_first(&[target.clone(), if is_regex(&arg(0)) { arg(0) } else { c_re_pattern(&[arg(0)]) }, arg(1)])
        }
        ("matches", V::Str(_)) => V::Bool(!matches!(c_re_matches(&[c_re_pattern(&[arg(0)]), target.clone()]), V::Nil)),
        ("charAt", V::Str(st)) => st.chars().nth(to_i64(&arg(0)) as usize).map_or_else(|| fail("String index out of range"), V::Char),
        ("codePointAt", V::Str(st)) => {
            st.chars().nth(to_i64(&arg(0)) as usize).map_or_else(|| fail("String index out of range"), |c| V::Int(c as i64))
        }
        ("lastIndexOf", V::Str(st)) => {
            let needle = disp(&arg(0));
            match st.rfind(needle.as_str()) {
                Some(i) => V::Int(st[..i].chars().count() as i64),
                None => V::Int(-1),
            }
        }
        ("stripLeading", V::Str(_)) => str_triml(&[target.clone()]),
        ("stripTrailing", V::Str(_)) => str_trimr(&[target.clone()]),
        ("strip", V::Str(_)) => str_trim(&[target.clone()]),
        ("isBlank", V::Str(_)) => str_blank_Q(&[target.clone()]),
        ("repeat", V::Str(st)) => s(&st.repeat(to_i64(&arg(0)).max(0) as usize)),
        ("concat", V::Str(st)) => s(&format!("{}{}", st, disp(&arg(0)))),
        ("equalsIgnoreCase", V::Str(st)) => V::Bool(st.to_lowercase() == disp(&arg(0)).to_lowercase()),
        ("toCharArray" | "split('')", V::Str(st)) => vecv(st.chars().map(V::Char).collect()),
        ("chars", V::Str(st)) => vecv(st.chars().map(|c| V::Int(c as i64)).collect()),
        ("compareTo", _) => c_compare(&[target.clone(), arg(0)]),
        ("equals", _) => V::Bool(eq(target, &arg(0))),
        ("hashCode", _) => c_hash(&[target.clone()]),
        ("getClass", _) => c_type(&[target.clone()]),
        ("intValue" | "longValue", _) => V::Int(to_i64(target)),
        ("doubleValue" | "floatValue", _) => V::Float(num(target)),
        ("isNaN", _) => V::Bool(num(target).is_nan()),
        ("isInfinite", _) => V::Bool(num(target).is_infinite()),
        ("size", _) => c_count(&[target.clone()]),
        ("get", V::Atom(c)) => c_get(&[c.borrow().clone(), arg(0)]),
        ("get", _) => c_get(&[target.clone(), arg(0)]),
        ("containsKey", V::Atom(c)) => c_contains_Q(&[c.borrow().clone(), arg(0)]),
        ("containsKey", _) => c_contains_Q(&[target.clone(), arg(0)]),
        ("contains", V::Atom(c)) => {
            let coll = c.borrow().clone();
            match &coll {
                V::Set(_) | V::Map(_) => c_contains_Q(&[coll.clone(), arg(0)]),
                _ => V::Bool(items(&coll).iter().any(|x| eq(x, &arg(0)))),
            }
        }
        ("put", V::Atom(c)) => {
            let old = c.borrow().clone();
            let prev = c_get(&[old.clone(), arg(0)]);
            *c.borrow_mut() = c_assoc(&[old, arg(0), arg(1)]);
            prev
        }
        ("set", V::Atom(c)) => {
            let old = c.borrow().clone();
            let prev = c_get(&[old.clone(), arg(0)]);
            *c.borrow_mut() = c_assoc(&[old, arg(0), arg(1)]);
            prev
        }
        ("remove", V::Atom(c)) => {
            let old = c.borrow().clone();
            let (new, prev) = match &old {
                V::Map(_) => (c_dissoc(&[old.clone(), arg(0)]), c_get(&[old.clone(), arg(0)])),
                V::Set(_) => (c_disj(&[old.clone(), arg(0)]), c_contains_Q(&[old.clone(), arg(0)])),
                V::Vector(xs) => {
                    let i = to_i64(&arg(0)) as usize;
                    let mut ys = (**xs).clone();
                    if i >= ys.len() {
                        fail("Index out of range");
                    }
                    let prev = ys.remove(i);
                    (vecv(ys), prev)
                }
                _ => (old.clone(), V::Nil),
            };
            *c.borrow_mut() = new;
            prev
        }
        ("clear", V::Atom(c)) => {
            let empty = c_empty(&[c.borrow().clone()]);
            *c.borrow_mut() = empty;
            V::Nil
        }
        ("keySet" | "keys", V::Atom(c)) => setv(items(&c_keys(&[c.borrow().clone()]))),
        ("values", V::Atom(c)) => vecv(items(&c_vals(&[c.borrow().clone()]))),
        ("length", V::Atom(c)) => match &*c.borrow() {
            V::Str(st) => V::Int(st.chars().count() as i64),
            other => c_count(&[other.clone()]),
        },
        ("insert", V::Atom(c)) => {
            let old = c.borrow().clone();
            let at = to_i64(&arg(0)) as usize;
            let new = match &old {
                V::Str(st) => {
                    let mut cs: Vec<char> = st.chars().collect();
                    let ins: Vec<char> = disp(&arg(1)).chars().collect();
                    cs.splice(at.min(cs.len())..at.min(cs.len()), ins);
                    s(&cs.into_iter().collect::<String>())
                }
                other => {
                    let mut xs = items(other);
                    xs.insert(at.min(xs.len()), arg(1));
                    vecv(xs)
                }
            };
            *c.borrow_mut() = new;
            target.clone()
        }
        ("reverse", V::Atom(c)) => {
            let old = c.borrow().clone();
            *c.borrow_mut() = match &old {
                V::Str(st) => s(&st.chars().rev().collect::<String>()),
                other => vecv(items(other).into_iter().rev().collect()),
            };
            target.clone()
        }
        ("length", _) => c_count(&[target.clone()]),
        ("filter", _) => c_filter(&[arg(0), target.clone()]),
        ("forEach", _) => {
            for x in items(target) {
                call(&arg(0), &[x]);
            }
            V::Nil
        }
        ("join", _) => str_join(&[if args.is_empty() { s("") } else { arg(0) }, target.clone()]),
        ("contains", _) => V::Bool(items(target).iter().any(|x| eq(x, &arg(0)))),
        ("first", _) => c_first(&[target.clone()]),
        ("last", _) => c_last(&[target.clone()]),
        ("add" | "append", V::Atom(c)) => {
            let old = c.borrow().clone();
            let new = match &old {
                V::Str(st) => s(&format!("{}{}", st, disp(&arg(0)))),
                other => c_conj(&[other.clone(), arg(0)]),
            };
            *c.borrow_mut() = new;
            target.clone()
        }
        ("abs", _) => c_abs(&[target.clone()]),
        ("floor", _) => V::Int(num(target).floor() as i64),
        ("ceil", _) => V::Int(num(target).ceil() as i64),
        ("round", _) => V::Int(num(target).round() as i64),
        _ => fail(&format!("interop method '.{}' is not supported", method)),
    }
}

// ---- reduced, delays and other reference types ---------------------------

pub fn c_reduced(a: &[V]) -> V {
    obj(ObjKind::Reduced, "Reduced", vec![(kw("val"), a[0].clone())], Vec::new(), Vec::new())
}

pub fn c_reduced_Q(a: &[V]) -> V {
    V::Bool(matches!(&a[0], V::Obj(o) if o.kind == ObjKind::Reduced))
}

pub fn c_unreduced(a: &[V]) -> V {
    match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Reduced => obj_field(o, "val"),
        other => other.clone(),
    }
}

pub fn c_ensure_reduced(a: &[V]) -> V {
    if truthy(&c_reduced_Q(a)) { a[0].clone() } else { c_reduced(a) }
}

fn reduce_from(f: &V, init: V, coll: &V) -> V {
    if let V::Obj(o) = coll {
        if o.kind == ObjKind::Eduction {
            return c_transduce(&[obj_field(o, "xform"), c_completing(&[f.clone()]), init, obj_field(o, "input")]);
        }
    }
    let mut acc = init;
    let mut cur = coll.clone();
    if !is_lazy(coll) {
        for x in items(coll) {
            acc = call(f, &[acc, x]);
            if let V::Obj(o) = &acc {
                if o.kind == ObjKind::Reduced {
                    return obj_field(o, "val");
                }
            }
        }
        return acc;
    }
    while let Some((x, rest)) = seq_step(&cur) {
        acc = call(f, &[acc, x]);
        if let V::Obj(o) = &acc {
            if o.kind == ObjKind::Reduced {
                return obj_field(o, "val");
            }
        }
        cur = rest;
    }
    acc
}

// ---- transducers ----------------------------------------------------------

fn xf_step(step: impl Fn(&V, &[V]) -> V + Send + Sync + Clone + 'static) -> V {
    xf_state(|| (), move |rf, _, args| step(rf, args))
}

fn xf_state<S>(
    init: impl Fn() -> S + Send + Sync + 'static,
    step: impl Fn(&V, &RefCell<S>, &[V]) -> V + Send + Sync + Clone + 'static,
) -> V
where
    S: Send + Sync + 'static,
{
    fnv(move |a| {
        let rf = a[0].clone();
        let state = RefCell::new(init());
        let step = step.clone();
        fnv(move |args| {
            if args.len() < 2 { call(&rf, args) } else { step(&rf, &state, args) }
        })
    })
}

fn xf_map(f: V, indexed: bool, keep: bool) -> V {
    xf_state(|| 0i64, move |rf, index, args| {
        let result = if indexed {
            let mut index = index.borrow_mut();
            let at = *index;
            *index += 1;
            drop(index);
            call(&f, &[V::Int(at), args[1].clone()])
        } else {
            call(&f, &args[1..])
        };
        if keep && matches!(result, V::Nil) {
            args[0].clone()
        } else {
            call(rf, &[args[0].clone(), result])
        }
    })
}

fn xf_filter(f: V, invert: bool) -> V {
    xf_step(move |rf, args| {
        if truthy(&call(&f, &args[1..])) != invert {
            call(rf, args)
        } else {
            args[0].clone()
        }
    })
}

fn xf_take_drop(n: i64, take: bool) -> V {
    xf_state(move || n.max(0), move |rf, remaining, args| {
        let left = {
            let mut remaining = remaining.borrow_mut();
            let left = *remaining;
            *remaining = left.saturating_sub(1).max(0);
            left
        };
        match (take, left) {
            (true, 0) => c_ensure_reduced(&args[..1]),
            (true, 1) => c_ensure_reduced(&[call(rf, args)]),
            (false, 1..) => args[0].clone(),
            _ => call(rf, args),
        }
    })
}

fn xf_while(f: V, take: bool) -> V {
    xf_state(|| true, move |rf, dropping, args| {
        if take {
            if truthy(&call(&f, &args[1..])) { call(rf, args) }
            else { c_ensure_reduced(&args[..1]) }
        } else {
            let active = *dropping.borrow();
            if active && truthy(&call(&f, &args[1..])) {
                args[0].clone()
            } else {
                *dropping.borrow_mut() = false;
                call(rf, args)
            }
        }
    })
}

fn xf_distinct(adjacent: bool) -> V {
    xf_state(
        || (None::<V>, PSet::new()),
        move |rf, state, args| {
            let value = &args[1];
            let mut state = state.borrow_mut();
            let duplicate = if adjacent {
                state.0.replace(value.clone()).is_some_and(|previous| eq(&previous, value))
            } else if state.1.contains(value) {
                true
            } else {
                state.1 = state.1.conj(value.clone());
                false
            };
            drop(state);
            if duplicate { args[0].clone() } else { call(rf, args) }
        },
    )
}

fn xf_partition(size: Option<usize>, key: Option<V>) -> V {
    fnv(move |a| {
        let rf = a[0].clone();
        let key = key.clone();
        let pending = RefCell::new((None::<V>, Vec::<V>::new()));
        fnv(move |args| match args {
            [] => call(&rf, args),
            [result] => {
                let group = std::mem::take(&mut pending.borrow_mut().1);
                let result = if group.is_empty() { result.clone() } else {
                    c_unreduced(&[call(&rf, &[result.clone(), vecv(group)])])
                };
                call(&rf, &[result])
            }
            [result, input] => {
                let mut state = pending.borrow_mut();
                if let Some(size) = size {
                    state.1.push(input.clone());
                    if state.1.len() < size {
                        return result.clone();
                    }
                    let group = vecv(std::mem::take(&mut state.1));
                    drop(state);
                    return call(&rf, &[result.clone(), group]);
                }
                drop(state);
                let next_key = call(key.as_ref().unwrap(), std::slice::from_ref(input));
                let mut state = pending.borrow_mut();
                let old_key = state.0.replace(next_key.clone());
                if old_key.is_none_or(|old| eq(&old, &next_key)) {
                    state.1.push(input.clone());
                    return result.clone();
                }
                let group = vecv(std::mem::take(&mut state.1));
                drop(state);
                let result = call(&rf, &[result.clone(), group]);
                if !truthy(&c_reduced_Q(std::slice::from_ref(&result))) {
                    pending.borrow_mut().1.push(input.clone());
                }
                result
            }
            _ => fail("partition transducer expects one input at a time"),
        })
    })
}

pub fn c_cat(a: &[V]) -> V {
    let rf = a[0].clone();
    fnv(move |args| {
        if args.len() < 2 {
            return call(&rf, args);
        }
        let mut result = args[0].clone();
        let mut input = args[1].clone();
        while let Some((value, rest)) = seq_step(&input) {
            result = call(&rf, &[result, value]);
            if truthy(&c_reduced_Q(std::slice::from_ref(&result))) {
                break;
            }
            input = rest;
        }
        result
    })
}

pub fn c_completing(a: &[V]) -> V {
    let step = a[0].clone();
    let complete = a.get(1).cloned();
    fnv(move |args| match args {
        [result] => complete.as_ref().map_or_else(|| result.clone(), |f| call(f, args)),
        _ => call(&step, args),
    })
}

pub fn c_transduce(a: &[V]) -> V {
    let (init, input) = match a {
        [_, rf, input] => (call(rf, &[]), input),
        [_, _, init, input] => (init.clone(), input),
        _ => fail("transduce expects an xform, reducing function, optional init and collection"),
    };
    let rf = call(&a[0], &a[1..2]);
    let result = reduce_from(&rf, init, input);
    call(&rf, &[result])
}

struct XfSequence {
    inputs: Vec<V>,
    rf: V,
    result: V,
    output: Rc<RefCell<VecDeque<V>>>,
    done: bool,
}

impl XfSequence {
    fn next(&mut self) -> Option<V> {
        loop {
            if let Some(value) = self.output.borrow_mut().pop_front() {
                return Some(value);
            }
            if self.done {
                return None;
            }
            let mut args = vec![self.result.clone()];
            for input in &mut self.inputs {
                let Some((value, rest)) = seq_step(input) else {
                    self.finish();
                    break;
                };
                args.push(value);
                *input = rest;
            }
            if !self.done {
                self.result = call(&self.rf, &args);
                if truthy(&c_reduced_Q(std::slice::from_ref(&self.result))) {
                    self.result = c_unreduced(std::slice::from_ref(&self.result));
                    self.finish();
                }
            }
        }
    }

    fn finish(&mut self) {
        call(&self.rf, std::slice::from_ref(&self.result));
        self.done = true;
    }
}

fn xf_sequence_tail(mut state: XfSequence) -> V {
    lazy_step(move || {
        let value = state.next()?;
        Some((value, xf_sequence_tail(state)))
    })
}

fn xf_sequence(xform: &V, inputs: Vec<V>) -> V {
    let output = Rc::new(RefCell::new(VecDeque::new()));
    let queue = output.clone();
    let sink = fnv(move |a| match a {
        [] => V::Nil,
        [result] => result.clone(),
        [result, input] => {
            queue.borrow_mut().push_back(input.clone());
            result.clone()
        }
        _ => fail("sequence requires a transducer producing single elements"),
    });
    let rf = call(xform, &[sink]);
    let result = call(&rf, &[]);
    xf_sequence_tail(XfSequence { inputs, rf, result, output, done: false })
}

pub fn c_sequence(a: &[V]) -> V {
    match a {
        [V::Nil] => listv(Vec::new()),
        [v @ (V::List(_) | V::Lazy(_))] => v.clone(),
        [V::Obj(o)] if o.kind == ObjKind::Eduction => eduction_sequence(o),
        [v] => listv(items(v)),
        [xform, inputs @ ..] if !inputs.is_empty() => xf_sequence(xform, inputs.to_vec()),
        _ => fail("sequence expects a collection, or an xform and collections"),
    }
}

pub fn c_eduction(a: &[V]) -> V {
    let Some((input, transforms)) = a.split_last() else {
        fail("eduction expects a collection");
    };
    obj(ObjKind::Eduction, "Eduction",
        vec![(kw("input"), input.clone()), (kw("xform"), c_comp(transforms))],
        Vec::new(), Vec::new())
}

fn eduction_sequence(o: &Obj) -> V {
    xf_sequence(&obj_field(o, "xform"), vec![obj_field(o, "input")])
}

pub fn c_take_nth(a: &[V]) -> V {
    let n = to_i64(&a[0]);
    if n <= 0 {
        fail("take-nth requires a positive interval");
    }
    let xform = xf_state(|| 0, move |rf, remaining, args| {
        let mut remaining = remaining.borrow_mut();
        let emit = *remaining == 0;
        *remaining = if emit { n - 1 } else { *remaining - 1 };
        drop(remaining);
        if emit { call(rf, args) } else { args[0].clone() }
    });
    a.get(1).map_or_else(|| xform.clone(), |input| xf_sequence(&xform, vec![input.clone()]))
}

pub fn c_replace(a: &[V]) -> V {
    let replacements = a[0].clone();
    let replace = fnv(move |args| get_in(&replacements, &args[0]).unwrap_or_else(|| args[0].clone()));
    match a.get(1) {
        None => xf_map(replace, false, false),
        Some(v @ V::Vector(_)) => c_mapv(&[replace, v.clone()]),
        Some(input) => c_map(&[replace, input.clone()]),
    }
}

pub fn c_random_sample(a: &[V]) -> V {
    let probability = num(&a[0]);
    let predicate = fnv(move |_| V::Bool(num(&c_rand(&[])) < probability));
    match a.get(1) {
        None => xf_filter(predicate, false),
        Some(input) => c_filter(&[predicate, input.clone()]),
    }
}

// (rt-delay f)
pub fn c_rt_delay(a: &[V]) -> V {
    let state = c_atom(&[vecv(vec![V::Bool(false), a[0].clone()])]);
    obj(ObjKind::Delay, "Delay", vec![(kw("state"), state)], Vec::new(), Vec::new())
}

// The body runs once, holding the delay's lock (other threads wait).
fn force_delay(o: &Obj) -> V {
    let V::Atom(c) = obj_field(o, "state") else { return V::Nil };
    let mut g = c.borrow_mut();
    let st = items(&g);
    if truthy(&st[0]) {
        return st[1].clone();
    }
    let v = call(&st[1], &[]);
    *g = vecv(vec![V::Bool(true), v.clone()]);
    v
}

pub fn c_force(a: &[V]) -> V {
    match &a[0] {
        V::Obj(o) if o.kind == ObjKind::Delay => force_delay(o),
        other => other.clone(),
    }
}

pub fn c_delay_Q(a: &[V]) -> V {
    V::Bool(matches!(&a[0], V::Obj(o) if o.kind == ObjKind::Delay))
}

// ---- clojure.core.async -----------------------------------------------------------

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};

#[derive(Clone, Copy)]
enum AsyncBuffer {
    Fixed(usize),
    Dropping(usize),
    Sliding(usize),
    Promise,
}

pub struct AsyncChannel {
    buffer: AsyncBuffer,
    state: RefCell<AsyncChannelState>,
}

#[derive(Default)]
struct AsyncChannelState {
    closed: bool,
    values: VecDeque<V>,
    puts: VecDeque<(AsyncPending, V)>,
    takes: VecDeque<AsyncPending>,
}

type AsyncTicket = Rc<RefCell<Option<(usize, V)>>>;

enum AsyncPending {
    Wait(AsyncTicket, usize),
    Callback(V, BindingFrames),
    Ignore,
}

impl AsyncPending {
    fn pending(&self) -> bool {
        match self {
            Self::Wait(ticket, _) => ticket.borrow().is_none(),
            _ => true,
        }
    }

    fn finish(self, value: V) {
        match self {
            Self::Wait(ticket, index) => {
                *ticket.borrow_mut() = Some((index, value));
                ASYNC_READY.notify_all();
            }
            Self::Callback(callback, frames) => {
                async_detach_bound(frames, move || { call(&callback, &[value]); });
            }
            Self::Ignore => {}
        }
    }
}

struct AsyncOperation {
    channel: Rc<AsyncChannel>,
    put: Option<V>,
}

// The gate makes selecting an operation and committing its transfer atomic,
// including when both parties are choosing among several channels.
static ASYNC_GATE: Mutex<()> = Mutex::new(());
static ASYNC_READY: Condvar = Condvar::new();

fn async_gate() -> MutexGuard<'static, ()> {
    ASYNC_GATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn async_new(buffer: AsyncBuffer) -> V {
    V::Channel(Rc::new(AsyncChannel {
        buffer,
        state: RefCell::new(AsyncChannelState::default()),
    }))
}

fn async_channel(value: &V) -> Rc<AsyncChannel> {
    match value {
        V::Channel(channel) => channel.clone(),
        _ => fail("core.async expected a channel"),
    }
}

fn async_put_value(value: &V) -> V {
    if matches!(value, V::Nil) {
        fail("Can't put nil on a channel");
    }
    value.clone()
}

fn async_try_operation(op: &AsyncOperation) -> Option<V> {
    let mut state = op.channel.state.borrow_mut();
    if let Some(value) = &op.put {
        if state.closed {
            return Some(V::Bool(false));
        }
        if matches!(op.channel.buffer, AsyncBuffer::Promise) {
            if state.values.is_empty() {
                state.values.push_back(value.clone());
                while let Some(take) = state.takes.pop_front() {
                    if take.pending() {
                        take.finish(value.clone());
                    }
                }
            }
            return Some(V::Bool(true));
        }
        while let Some(take) = state.takes.pop_front() {
            if take.pending() {
                take.finish(value.clone());
                return Some(V::Bool(true));
            }
        }
        match op.channel.buffer {
            AsyncBuffer::Fixed(capacity) if state.values.len() >= capacity => return None,
            AsyncBuffer::Dropping(capacity) if state.values.len() >= capacity => {}
            AsyncBuffer::Sliding(capacity) if state.values.len() >= capacity => {
                state.values.pop_front();
                state.values.push_back(value.clone());
            }
            _ => state.values.push_back(value.clone()),
        }
        return Some(V::Bool(true));
    }

    if matches!(op.channel.buffer, AsyncBuffer::Promise) {
        return state.values.front().cloned().or_else(|| state.closed.then_some(V::Nil));
    }
    if let Some(value) = state.values.pop_front() {
        while let Some((pending, queued)) = state.puts.pop_front() {
            if pending.pending() {
                state.values.push_back(queued);
                pending.finish(V::Bool(true));
                break;
            }
        }
        return Some(value);
    }
    while let Some((pending, value)) = state.puts.pop_front() {
        if pending.pending() {
            pending.finish(V::Bool(true));
            return Some(value);
        }
    }
    state.closed.then_some(V::Nil)
}

fn async_register(operations: &[AsyncOperation], order: &[usize]) -> AsyncTicket {
    let ticket = Rc::new(RefCell::new(None));
    for &index in order {
        async_enqueue(&operations[index], AsyncPending::Wait(ticket.clone(), index));
    }
    ticket
}

fn async_enqueue(op: &AsyncOperation, pending: AsyncPending) {
    let mut state = op.channel.state.borrow_mut();
    if let Some(value) = &op.put {
        state.puts.push_back((pending, value.clone()));
    } else {
        state.takes.push_back(pending);
    }
}

fn async_wait(
    mut gate: MutexGuard<'static, ()>,
    operations: &[AsyncOperation],
    ticket: &AsyncTicket,
) -> (usize, V) {
    loop {
        let result = ticket.borrow().clone();
        if let Some(result) = result {
            for op in operations {
                let mut state = op.channel.state.borrow_mut();
                state.takes.retain(AsyncPending::pending);
                state.puts.retain(|(pending, _)| pending.pending());
            }
            return result;
        }
        gate = ASYNC_READY.wait(gate).unwrap_or_else(|e| e.into_inner());
    }
}

fn async_close(channel: &AsyncChannel) {
    let _gate = async_gate();
    let mut state = channel.state.borrow_mut();
    state.closed = true;
    let value = if matches!(channel.buffer, AsyncBuffer::Promise) {
        state.values.front().cloned().unwrap_or(V::Nil)
    } else {
        V::Nil
    };
    while let Some(take) = state.takes.pop_front() {
        if take.pending() {
            take.finish(value.clone());
        }
    }
}

fn async_single(operation: AsyncOperation, block: bool) -> Option<V> {
    let gate = async_gate();
    if let Some(value) = async_try_operation(&operation) {
        return Some(value);
    }
    if !block {
        return None;
    }
    let operations = [operation];
    let ticket = async_register(&operations, &[0]);
    Some(async_wait(gate, &operations, &ticket).1)
}

fn async_detach(f: impl FnOnce() + Send + 'static) {
    async_detach_bound(binding_frames(), f);
}

fn async_detach_bound(frames: BindingFrames, f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        install_binding_frames(frames);
        struct DropBindings;
        impl Drop for DropBindings {
            fn drop(&mut self) { drop_binding_frames(); }
        }
        let _bindings = DropBindings;
        f();
    });
}

fn async_callback(operation: AsyncOperation, callback: Option<V>, on_caller: bool) -> Option<V> {
    let gate = async_gate();
    if let Some(value) = async_try_operation(&operation) {
        drop(gate);
        if let Some(callback) = callback {
            let argument = value.clone();
            if on_caller {
                call(&callback, &[argument]);
            } else {
                async_detach(move || { call(&callback, &[argument]); });
            }
        }
        Some(value)
    } else {
        let pending = callback.map_or_else(|| AsyncPending::Ignore, |f| {
            AsyncPending::Callback(f, binding_frames())
        });
        async_enqueue(&operation, pending);
        None
    }
}

fn async_buffer_size(value: &V, min: i64) -> usize {
    match value {
        V::Int(n) if *n >= min => usize::try_from(*n).unwrap_or_else(|_| fail("Channel buffer size is too large")),
        _ => fail("Invalid core.async buffer size"),
    }
}

fn async_buffer_spec(kind: &str, size: &V) -> V {
    let size = async_buffer_size(size, 1);
    obj(ObjKind::Type, "AsyncBuffer", vec![(kw("kind"), kw(kind)), (kw("size"), V::Int(size as i64))],
        Vec::new(), Vec::new())
}

pub fn async_buffer(a: &[V]) -> V {
    async_buffer_spec("fixed", &a[0])
}

pub fn async_dropping_buffer(a: &[V]) -> V {
    async_buffer_spec("dropping", &a[0])
}

pub fn async_sliding_buffer(a: &[V]) -> V {
    async_buffer_spec("sliding", &a[0])
}

pub fn async_unblocking_buffer_Q(a: &[V]) -> V {
    V::Bool(matches!(&a[0], V::Obj(o) if &*o.class == "AsyncBuffer"
        && matches!(obj_field(o, "kind"), V::Kw(kind) if matches!(&*kind, "dropping" | "sliding"))))
}

pub fn async_chan(a: &[V]) -> V {
    let buffer = match a {
        [] | [V::Nil] => AsyncBuffer::Fixed(0),
        [size @ V::Int(_)] => AsyncBuffer::Fixed(async_buffer_size(size, 0)),
        [V::Obj(o)] if &*o.class == "AsyncBuffer" => {
            let size = async_buffer_size(&obj_field(o, "size"), 1);
            match obj_field(o, "kind") {
                V::Kw(kind) if &*kind == "dropping" => AsyncBuffer::Dropping(size),
                V::Kw(kind) if &*kind == "sliding" => AsyncBuffer::Sliding(size),
                _ => AsyncBuffer::Fixed(size),
            }
        }
        [_] => fail("chan expects a buffer or capacity"),
        _ => fail("core.async channel transducers are unsupported"),
    };
    async_new(buffer)
}

pub fn async_promise_chan(a: &[V]) -> V {
    if !a.is_empty() {
        fail("core.async channel transducers are unsupported");
    }
    async_new(AsyncBuffer::Promise)
}

pub fn async_close_B(a: &[V]) -> V {
    async_close(&async_channel(&a[0]));
    V::Nil
}

pub fn async__LT_B_B(a: &[V]) -> V {
    async_single(AsyncOperation { channel: async_channel(&a[0]), put: None }, true).unwrap()
}

pub fn async__GT_B_B(a: &[V]) -> V {
    async_single(AsyncOperation { channel: async_channel(&a[0]), put: Some(async_put_value(&a[1])) }, true).unwrap()
}

pub fn async__LT_B(a: &[V]) -> V {
    async__LT_B_B(a)
}

pub fn async__GT_B(a: &[V]) -> V {
    async__GT_B_B(a)
}

pub fn async_offer_B(a: &[V]) -> V {
    async_single(AsyncOperation { channel: async_channel(&a[0]), put: Some(async_put_value(&a[1])) }, false)
        .unwrap_or(V::Nil)
}

pub fn async_poll_B(a: &[V]) -> V {
    async_single(AsyncOperation { channel: async_channel(&a[0]), put: None }, false)
        .unwrap_or(V::Nil)
}

pub fn async_put_B(a: &[V]) -> V {
    let operation = AsyncOperation { channel: async_channel(&a[0]), put: Some(async_put_value(&a[1])) };
    async_callback(operation, a.get(2).cloned(), a.get(3).is_none_or(truthy))
        .unwrap_or(V::Bool(true))
}

pub fn async_take_B(a: &[V]) -> V {
    let operation = AsyncOperation { channel: async_channel(&a[0]), put: None };
    async_callback(operation, Some(a[1].clone()), a.get(2).is_none_or(truthy));
    V::Nil
}

pub fn async_alts_B_B(a: &[V]) -> V {
    let options = match &a[1..] {
        [map @ V::Map(_)] => map.clone(),
        pairs => mapv(pairs.to_vec()),
    };
    let operations: Vec<_> = items(&a[0]).iter().map(|port| match port {
        V::Vector(pair) if pair.len() == 2 => AsyncOperation {
            channel: async_channel(&pair[0]), put: Some(async_put_value(&pair[1])),
        },
        _ => AsyncOperation { channel: async_channel(port), put: None },
    }).collect();
    let mut order: Vec<_> = (0..operations.len()).collect();
    if !get_in(&options, &kw("priority")).is_some_and(|value| truthy(&value)) {
        for i in (1..order.len()).rev() {
            order.swap(i, rand_below((i + 1) as u64) as usize);
        }
    }
    let gate = async_gate();
    let ready = order.iter().find_map(|&index| {
        async_try_operation(&operations[index]).map(|value| (index, value))
    });
    let (index, value) = if let Some(ready) = ready {
        ready
    } else if let Some(default) = get_in(&options, &kw("default")) {
        return vecv(vec![default, kw("default")]);
    } else {
        if operations.is_empty() {
            drop(gate);
            fail("alts!! needs at least one channel operation");
        }
        let ticket = async_register(&operations, &order);
        async_wait(gate, &operations, &ticket)
    };
    vecv(vec![value, V::Channel(operations[index].channel.clone())])
}

pub fn async_alts_B(a: &[V]) -> V {
    async_alts_B_B(a)
}

pub fn async_timeout(a: &[V]) -> V {
    let delay = to_i64(&a[0]).max(0) as u64;
    let channel = async_new(AsyncBuffer::Fixed(0));
    let timer = async_channel(&channel);
    async_detach(move || {
        std::thread::sleep(std::time::Duration::from_millis(delay));
        async_close(&timer);
    });
    channel
}

fn async_task(f: impl FnOnce() -> V + Send + 'static) -> V {
    let channel = async_new(AsyncBuffer::Fixed(1));
    let result = async_channel(&channel);
    async_detach(move || {
        struct CloseOnExit(Rc<AsyncChannel>);
        impl Drop for CloseOnExit {
            fn drop(&mut self) { async_close(&self.0); }
        }
        let result = CloseOnExit(result);
        match catch_clj(f) {
            Ok(value) if !matches!(value, V::Nil) => {
                async_single(AsyncOperation { channel: result.0.clone(), put: Some(value) }, true);
            }
            Err(error) => eprintln!("core.async worker: {}", pr(&error, false)),
            _ => {}
        }
    });
    channel
}

pub fn async_thread_call(a: &[V]) -> V {
    let f = a[0].clone();
    async_task(move || call(&f, &[]))
}

pub fn async_pipe(a: &[V]) -> V {
    let from = a[0].clone();
    let to = a[1].clone();
    let dst = to.clone();
    let close = a.get(2).is_none_or(truthy);
    async_detach(move || loop {
        let value = async__LT_B_B(std::slice::from_ref(&from));
        if matches!(value, V::Nil) {
            if close {
                async_close_B(&[dst]);
            }
            break;
        }
        if !truthy(&async__GT_B_B(&[dst.clone(), value])) {
            break;
        }
    });
    to
}

pub fn async_onto_chan_B(a: &[V]) -> V {
    let channel = a[0].clone();
    let mut source = a[1].clone();
    let close = a.get(2).is_none_or(truthy);
    async_task(move || {
        while let Some((value, tail)) = seq_step(&source) {
            if !truthy(&async__GT_B_B(&[channel.clone(), value])) {
                break;
            }
            source = tail;
        }
        if close {
            async_close_B(&[channel]);
        }
        V::Nil
    })
}

pub fn async_onto_chan_B_B(a: &[V]) -> V {
    async_onto_chan_B(a)
}

pub fn async_onto_chan(a: &[V]) -> V {
    async_onto_chan_B(a)
}

pub fn async_to_chan_B(a: &[V]) -> V {
    let channel = async_new(AsyncBuffer::Fixed(1));
    async_onto_chan_B(&[channel.clone(), a[0].clone()]);
    channel
}

pub fn async_to_chan_B_B(a: &[V]) -> V {
    async_to_chan_B(a)
}

pub fn async_to_chan(a: &[V]) -> V {
    async_to_chan_B(a)
}

pub fn async_into(a: &[V]) -> V {
    let mut collection = a[0].clone();
    let channel = a[1].clone();
    async_task(move || loop {
        let value = async__LT_B_B(std::slice::from_ref(&channel));
        if matches!(value, V::Nil) {
            return collection;
        }
        collection = c_conj(&[collection, value]);
    })
}

pub fn async_reduce(a: &[V]) -> V {
    let f = a[0].clone();
    let mut accumulator = a[1].clone();
    let channel = a[2].clone();
    async_task(move || loop {
        let value = async__LT_B_B(std::slice::from_ref(&channel));
        if matches!(value, V::Nil) {
            return accumulator;
        }
        accumulator = call(&f, &[accumulator, value]);
        if truthy(&c_reduced_Q(std::slice::from_ref(&accumulator))) {
            return c_unreduced(&[accumulator]);
        }
    })
}

// ---- concurrency ------------------------------------------------------------------
// Futures and agent actions run on OS threads. A future or promise holds a
// result cell: [:pending], [:ok value] or [:error exception].

static THREADS: Global<Vec<std::thread::JoinHandle<()>>> = Global::new(|| RefCell::new(Vec::new()));

// Runs f on a new thread with the caller's bindings.
fn spawn(f: impl FnOnce() + Send + 'static) {
    let frames = binding_frames();
    let h = std::thread::spawn(move || {
        install_binding_frames(frames);
        f();
        drop_binding_frames();
    });
    THREADS.with(|t| t.borrow_mut().push(h));
}

// Waits for every thread started by future, send or pmap (called when main
// returns, as the JVM waits for non-daemon threads).
pub fn join_threads() {
    loop {
        let hs: Vec<_> = THREADS.with(|t| std::mem::take(&mut *t.borrow_mut()));
        if hs.is_empty() {
            return;
        }
        for h in hs {
            let _ = h.join();
        }
    }
}

fn result_cell() -> V {
    c_atom(&[vecv(vec![kw("pending")])])
}

fn cell_state(cell: &V) -> (String, V) {
    let V::Atom(c) = cell else { return ("ok".into(), V::Nil) };
    let st = items(&c.borrow());
    (disp(&c_name(&st[..1])), st.get(1).cloned().unwrap_or(V::Nil))
}

fn complete(cell: &V, status: &str, v: V) -> bool {
    let V::Atom(c) = cell else { return false };
    let mut g = c.borrow_mut();
    if !matches!(&*g, V::Vector(xs) if eq(&xs[0], &kw("pending"))) {
        return false;
    }
    *g = vecv(vec![kw(status), v]);
    true
}

// Waits until the cell is complete or `timeout_ms` passes; None on timeout.
fn await_cell(cell: &V, timeout_ms: Option<i64>) -> Option<(String, V)> {
    let start = std::time::Instant::now();
    let mut pause = 1u64;
    loop {
        let (status, v) = cell_state(cell);
        if status != "pending" {
            return Some((status, v));
        }
        if timeout_ms.is_some_and(|t| start.elapsed().as_millis() as i64 >= t) {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_micros(pause));
        pause = (pause * 2).min(2000);
    }
}

fn pending_obj(class: &str) -> V {
    obj(ObjKind::Future, class, vec![(kw("cell"), result_cell())], Vec::new(), Vec::new())
}

fn future_cell(v: &V) -> Option<V> {
    match v {
        V::Obj(o) if o.kind == ObjKind::Future => Some(obj_field(o, "cell")),
        _ => None,
    }
}

// (rt-future f) for (future body...), and (future-call f)
pub fn c_rt_future(a: &[V]) -> V {
    let fut = pending_obj("Future");
    let cell = future_cell(&fut).unwrap();
    let f = a[0].clone();
    spawn(move || {
        match catch_clj(|| call(&f, &[])) {
            Ok(v) => complete(&cell, "ok", v),
            Err(e) => complete(&cell, "error", e),
        };
    });
    fut
}

pub fn c_future_call(a: &[V]) -> V {
    c_rt_future(a)
}

pub fn c_future_Q(a: &[V]) -> V {
    V::Bool(matches!(&a[0], V::Obj(o) if o.kind == ObjKind::Future && &*o.class == "Future"))
}

pub fn c_future_done_Q(a: &[V]) -> V {
    V::Bool(future_cell(&a[0]).is_some_and(|c| cell_state(&c).0 != "pending"))
}

// Threads cannot be stopped: a cancelled future's result is discarded.
pub fn c_future_cancel(a: &[V]) -> V {
    let Some(cell) = future_cell(&a[0]) else { return V::Bool(false) };
    V::Bool(complete(&cell, "cancelled", V::Nil))
}

pub fn c_future_cancelled_Q(a: &[V]) -> V {
    V::Bool(future_cell(&a[0]).is_some_and(|c| cell_state(&c).0 == "cancelled"))
}

pub fn c_promise(_a: &[V]) -> V {
    pending_obj("Promise")
}

pub fn c_deliver(a: &[V]) -> V {
    if let Some(cell) = future_cell(&a[0]) {
        complete(&cell, "ok", a[1].clone());
    }
    a[0].clone()
}

// deref of a future or promise: (deref f) or (deref f timeout-ms default)
fn deref_pending(o: &Obj, a: &[V]) -> V {
    let cell = obj_field(o, "cell");
    let timeout = a.get(1).map(to_i64);
    match await_cell(&cell, timeout) {
        None => a.get(2).cloned().unwrap_or(V::Nil),
        Some((status, v)) => match status.as_str() {
            "ok" => v,
            "error" => throw_val(v),
            _ => throw_val(exception("CancellationException", V::Nil, V::Nil, V::Nil)),
        },
    }
}

// ---- refs and transactions

pub struct StmRef {
    state: RefCell<StmRefState>,
}

struct StmRefState {
    history: VecDeque<(u64, V)>,
    validator: V,
    watches: Rc<Vec<(V, V)>>,
}

impl StmRefState {
    fn latest(&self) -> &(u64, V) {
        self.history.back().unwrap()
    }

    fn at(&self, snapshot: u64) -> &(u64, V) {
        self.history.iter().rev().find(|(version, _)| *version <= snapshot)
            .expect("active transaction snapshot must remain in ref history")
    }

    fn publish(&mut self, clock: &StmClock, value: V) {
        let version = clock.version;
        if clock.snapshots.range(self.latest().0..version).next().is_none() {
            self.history.pop_back();
        }
        self.history.push_back((version, value));
        let oldest_snapshot = clock.snapshots.first_key_value().map_or(version, |(&snapshot, _)| snapshot);
        while self.history.get(1).is_some_and(|(version, _)| *version <= oldest_snapshot) {
            self.history.pop_front();
        }
    }
}

struct StmClock {
    version: u64,
    snapshots: std::collections::BTreeMap<u64, usize>,
}

// The clock serializes version publication. Transaction bodies, validators
// and commute functions run outside this lock.
static STM_CLOCK: Mutex<StmClock> = Mutex::new(StmClock {
    version: 0,
    snapshots: std::collections::BTreeMap::new(),
});

fn stm_clock() -> MutexGuard<'static, StmClock> {
    STM_CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
struct StmEntry {
    reference: Rc<StmRef>,
    value: Option<V>,
    write_version: Option<u64>,
    ensured_version: Option<u64>,
    commutes: Vec<(V, Vec<V>)>,
}

struct StmTransaction {
    snapshot: u64,
    entries: std::collections::HashMap<usize, StmEntry>,
    committing: bool,
    agent_actions: Vec<Vec<V>>,
}

impl StmTransaction {
    fn entry(&mut self, reference: &Rc<StmRef>) -> &mut StmEntry {
        self.entries.entry(stm_identity(reference)).or_insert_with(|| StmEntry {
            reference: reference.clone(),
            value: None,
            write_version: None,
            ensured_version: None,
            commutes: Vec::new(),
        })
    }
}

thread_local! {
    static STM_TRANSACTION: std::cell::RefCell<Option<StmTransaction>> = const { std::cell::RefCell::new(None) };
}

struct StmScope(u64);

impl StmScope {
    fn begin() -> Self {
        let mut clock = stm_clock();
        let snapshot = clock.version;
        *clock.snapshots.entry(snapshot).or_default() += 1;
        drop(clock);
        STM_TRANSACTION.with(|current| {
            *current.borrow_mut() = Some(StmTransaction {
                snapshot,
                entries: std::collections::HashMap::new(),
                committing: false,
                agent_actions: Vec::new(),
            });
        });
        Self(snapshot)
    }
}

impl Drop for StmScope {
    fn drop(&mut self) {
        STM_TRANSACTION.with(|current| { current.borrow_mut().take(); });
        let mut clock = stm_clock();
        let count = clock.snapshots.get_mut(&self.0).unwrap();
        *count -= 1;
        if *count == 0 {
            clock.snapshots.remove(&self.0);
        }
    }
}

fn stm_identity(reference: &Rc<StmRef>) -> usize {
    Rc::as_ptr(reference) as usize
}

fn stm_ref(value: &V) -> &Rc<StmRef> {
    match value {
        V::Ref(reference) => reference,
        _ => fail("expected a Ref"),
    }
}

fn stm_illegal(message: &str) -> ! {
    throw_val(exception("IllegalStateException", s(message), V::Nil, V::Nil))
}

fn stm_running() -> bool {
    STM_TRANSACTION.with(|current| current.borrow().is_some())
}

fn stm_modify<T>(f: impl FnOnce(&mut StmTransaction) -> T) -> T {
    STM_TRANSACTION.with(|current| {
        let mut active = current.borrow_mut();
        let Some(transaction) = active.as_mut() else { stm_illegal("No transaction running") };
        if transaction.committing {
            stm_illegal("Ref mutation during transaction commit");
        }
        f(transaction)
    })
}

fn stm_read(reference: &Rc<StmRef>) -> V {
    let (snapshot, staged) = STM_TRANSACTION.with(|current| {
        let active = current.borrow();
        active.as_ref().map_or((None, None), |transaction| {
            let value = transaction.entries.get(&stm_identity(reference)).and_then(|entry| entry.value.clone());
            (Some(transaction.snapshot), value)
        })
    });
    if let Some(value) = staged {
        return value;
    }
    let _clock = stm_clock();
    let state = reference.state.borrow();
    snapshot.map_or_else(|| state.latest(), |version| state.at(version)).1.clone()
}

fn stm_commute_value(reference: &Rc<StmRef>) -> V {
    if let Some(value) = stm_modify(|tx| tx.entry(reference).value.clone()) {
        return value;
    }
    let _clock = stm_clock();
    reference.state.borrow().latest().1.clone()
}

fn stm_apply(f: &V, value: V, args: &[V]) -> V {
    let mut values = vec![value];
    values.extend_from_slice(args);
    call(f, &values)
}

fn stm_validate(validator: &V, value: &V) {
    if !matches!(validator, V::Nil) && !truthy(&call(validator, std::slice::from_ref(value))) {
        stm_illegal("Invalid reference state");
    }
}

fn stm_versions_match(entries: &[StmEntry]) -> bool {
    entries.iter().all(|entry| {
        let current = entry.reference.state.borrow().latest().0;
        entry.write_version.is_none_or(|version| version == current)
            && entry.ensured_version.is_none_or(|version| version == current)
    })
}

struct StmUpdate<'a> {
    entry: &'a StmEntry,
    version: u64,
    old: V,
    value: V,
    validator: V,
}

struct StmNotice {
    reference: Rc<StmRef>,
    old: V,
    value: V,
    watches: Rc<Vec<(V, V)>>,
}

const STM_RETRY_LIMIT: usize = 10_000;

fn stm_commit() -> Option<Vec<StmNotice>> {
    let entries: Vec<_> = STM_TRANSACTION.with(|current| {
        let mut active = current.borrow_mut();
        let transaction = active.as_mut().unwrap();
        transaction.committing = true;
        transaction.entries.values().cloned().collect()
    });
    for _ in 0..STM_RETRY_LIMIT {
        let mut updates = {
            let _clock = stm_clock();
            if !stm_versions_match(&entries) {
                return None;
            }
            entries.iter().filter_map(|entry| {
                let value = entry.value.clone()?;
                let state = entry.reference.state.borrow();
                let (version, old) = state.latest();
                Some(StmUpdate {
                    entry,
                    version: *version,
                    old: old.clone(),
                    value,
                    validator: state.validator.clone(),
                })
            }).collect::<Vec<_>>()
        };
        if updates.is_empty() {
            return Some(Vec::new());
        }
        let prepared = catch_clj(|| {
            for update in &mut updates {
                if update.entry.write_version.is_none() {
                    update.value = update.entry.commutes.iter().fold(update.old.clone(), |value, (f, args)| {
                        stm_apply(f, value, args)
                    });
                    STM_TRANSACTION.with(|current| {
                        let mut active = current.borrow_mut();
                        active.as_mut().unwrap().entry(&update.entry.reference).value = Some(update.value.clone());
                    });
                }
            }
            for update in &updates {
                stm_validate(&update.validator, &update.value);
            }
            V::Nil
        });
        let mut clock = stm_clock();
        if !stm_versions_match(&entries) {
            return None;
        }
        if updates.iter().any(|update| {
            let state = update.entry.reference.state.borrow();
            state.latest().0 != update.version || !identical(&state.validator, &update.validator)
        }) {
            drop(clock);
            std::thread::yield_now();
            continue;
        }
        if let Err(error) = prepared {
            drop(clock);
            throw_val(error);
        }
        clock.version += 1;
        let mut notices = Vec::new();
        for update in updates {
            let mut state = update.entry.reference.state.borrow_mut();
            state.publish(&clock, update.value.clone());
            if !state.watches.is_empty() {
                notices.push(StmNotice {
                    reference: update.entry.reference.clone(),
                    old: update.old,
                    value: update.value,
                    watches: state.watches.clone(),
                });
            }
        }
        return Some(notices);
    }
    stm_illegal("Transaction failed after reaching retry limit")
}

pub fn c_rt_dosync(a: &[V]) -> V {
    if stm_running() {
        return call(&a[0], &[]);
    }
    for _ in 0..STM_RETRY_LIMIT {
        let scope = StmScope::begin();
        let value = call(&a[0], &[]);
        if let Some(notices) = stm_commit() {
            let actions = STM_TRANSACTION.with(|current| {
                std::mem::take(&mut current.borrow_mut().as_mut().unwrap().agent_actions)
            });
            drop(scope);
            let notified = catch_clj(|| {
                for notice in notices {
                    let reference = V::Ref(notice.reference);
                    for (key, watch) in notice.watches.iter() {
                        call(watch, &[key.clone(), reference.clone(), notice.old.clone(), notice.value.clone()]);
                    }
                }
                V::Nil
            });
            for args in actions {
                c_send(&args);
            }
            if let Err(error) = notified {
                throw_val(error);
            }
            return value;
        }
        drop(scope);
        std::thread::yield_now();
    }
    stm_illegal("Transaction failed after reaching retry limit")
}

pub fn c_rt_io(a: &[V]) -> V {
    if stm_running() {
        stm_illegal(&disp(&a[0]));
    }
    call(&a[1], &[])
}

static LOCKING_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static LOCKING_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn c_rt_locking(a: &[V]) -> V {
    if LOCKING_ACTIVE.with(|active| active.get()) {
        return call(&a[1], &[]);
    }
    let _lock = LOCKING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct ResetLocking;
    impl Drop for ResetLocking {
        fn drop(&mut self) { LOCKING_ACTIVE.with(|active| active.set(false)); }
    }
    LOCKING_ACTIVE.with(|active| active.set(true));
    let _reset = ResetLocking;
    call(&a[1], &[])
}

fn stm_new(value: V, validator: V) -> Rc<StmRef> {
    Rc::new(StmRef {
        state: RefCell::new(StmRefState {
            history: VecDeque::from([(0, value)]),
            validator,
            watches: Rc::new(Vec::new()),
        }),
    })
}

pub fn c_ref(a: &[V]) -> V {
    let options = mapv(a[1..].to_vec());
    let validator = get_in(&options, &kw("validator")).unwrap_or(V::Nil);
    stm_validate(&validator, &a[0]);
    V::Ref(stm_new(a[0].clone(), validator))
}

fn stm_set(reference: &Rc<StmRef>, value: V) -> V {
    let snapshot = stm_modify(|transaction| transaction.snapshot);
    let version = reference.state.borrow().at(snapshot).0;
    stm_modify(|transaction| {
        let entry = transaction.entry(reference);
        if !entry.commutes.is_empty() {
            stm_illegal("Can't set after commute");
        }
        entry.write_version = Some(version);
        entry.value = Some(value.clone());
    });
    value
}

pub fn c_alter(a: &[V]) -> V {
    let reference = stm_ref(&a[0]);
    stm_modify(|_| ());
    let value = stm_apply(&a[1], stm_read(reference), &a[2..]);
    stm_set(reference, value)
}

pub fn c_commute(a: &[V]) -> V {
    let reference = stm_ref(&a[0]);
    let value = stm_apply(&a[1], stm_commute_value(reference), &a[2..]);
    stm_modify(|transaction| {
        let entry = transaction.entry(reference);
        entry.value = Some(value.clone());
        entry.commutes.push((a[1].clone(), a[2..].to_vec()));
    });
    value
}

pub fn c_ref_set(a: &[V]) -> V {
    stm_set(stm_ref(&a[0]), a[1].clone())
}

pub fn c_ensure(a: &[V]) -> V {
    let reference = stm_ref(&a[0]);
    let snapshot = stm_modify(|transaction| transaction.snapshot);
    let version = reference.state.borrow().at(snapshot).0;
    stm_modify(|transaction| transaction.entry(reference).ensured_version = Some(version));
    stm_read(reference)
}

pub fn c_get_validator(a: &[V]) -> V {
    stm_ref(&a[0]).state.borrow().validator.clone()
}

pub fn c_set_validator_B(a: &[V]) -> V {
    let reference = stm_ref(&a[0]);
    loop {
        let (version, value) = reference.state.borrow().latest().clone();
        stm_validate(&a[1], &value);
        let _clock = stm_clock();
        let mut state = reference.state.borrow_mut();
        if state.latest().0 == version {
            state.validator = a[1].clone();
            return V::Nil;
        }
    }
}

fn stm_update_watches(reference: &StmRef, update: impl Fn(&mut Vec<(V, V)>)) {
    loop {
        let previous = reference.state.borrow().watches.clone();
        let mut watches = previous.as_ref().clone();
        update(&mut watches);
        let _clock = stm_clock();
        let mut state = reference.state.borrow_mut();
        if Rc::ptr_eq(&state.watches, &previous) {
            state.watches = Rc::new(watches);
            return;
        }
    }
}

pub fn c_add_watch(a: &[V]) -> V {
    stm_update_watches(stm_ref(&a[0]), |watches| {
        if let Some((_, watch)) = watches.iter_mut().find(|(key, _)| eq(key, &a[1])) {
            *watch = a[2].clone();
        } else {
            watches.push((a[1].clone(), a[2].clone()));
        }
    });
    a[0].clone()
}

pub fn c_remove_watch(a: &[V]) -> V {
    stm_update_watches(stm_ref(&a[0]), |watches| watches.retain(|(key, _)| !eq(key, &a[1])));
    a[0].clone()
}

// ---- agents
// An agent holds its state, and a queue {:running bool, :q [[f args] ...]}
// drained in order by one worker thread at a time.

pub fn c_agent(a: &[V]) -> V {
    obj(
        ObjKind::Agent,
        "Agent",
        vec![
            (kw("state"), c_atom(&[a[0].clone()])),
            (kw("queue"), c_atom(&[vecv(vec![V::Bool(false), vecv(Vec::new())])])),
            (kw("error"), c_atom(&[V::Nil])),
        ],
        Vec::new(),
        Vec::new(),
    )
}

fn agent_cells(v: &V) -> (V, V, V) {
    match v {
        V::Obj(o) if o.kind == ObjKind::Agent => (obj_field(o, "state"), obj_field(o, "queue"), obj_field(o, "error")),
        _ => fail("expected an agent"),
    }
}

fn agent_worker(agent: V) {
    let (state, queue, error) = agent_cells(&agent);
    let V::Atom(q) = &queue else { return };
    loop {
        let action = {
            let mut g = q.borrow_mut();
            let st = items(&g);
            let mut pending = items(&st[1]);
            if pending.is_empty() {
                *g = vecv(vec![V::Bool(false), vecv(Vec::new())]);
                return;
            }
            let action = pending.remove(0);
            *g = vecv(vec![V::Bool(true), vecv(pending)]);
            action
        };
        if !matches!(c_deref(&[error.clone()]), V::Nil) {
            continue; // a failed agent drops its actions
        }
        let parts = items(&action);
        let mut args = vec![c_deref(&[state.clone()])];
        args.extend(items(&parts[1]));
        match catch_clj(|| call(&parts[0], &args)) {
            Ok(v) => {
                c_reset_B(&[state.clone(), v]);
            }
            Err(e) => {
                c_reset_B(&[error.clone(), e]);
            }
        }
    }
}

// (send agent f args...): queues the action; starts a worker if none runs.
pub fn c_send(a: &[V]) -> V {
    let (_, queue, _) = agent_cells(&a[0]);
    let V::Atom(q) = &queue else { return a[0].clone() };
    if stm_running() {
        stm_modify(|transaction| transaction.agent_actions.push(a.to_vec()));
        return a[0].clone();
    }
    let start = {
        let mut g = q.borrow_mut();
        let st = items(&g);
        let running = truthy(&st[0]);
        let mut pending = items(&st[1]);
        pending.push(vecv(vec![a[1].clone(), vecv(a[2..].to_vec())]));
        *g = vecv(vec![V::Bool(true), vecv(pending)]);
        !running
    };
    if start {
        let agent = a[0].clone();
        spawn(move || agent_worker(agent));
    }
    a[0].clone()
}

pub fn c_send_off(a: &[V]) -> V {
    c_send(a)
}

pub fn c_send_via(a: &[V]) -> V {
    c_send(&a[1..])
}

// (await agent...) waits until the agents' queues are drained.
pub fn c_await(a: &[V]) -> V {
    if stm_running() {
        stm_illegal("Can't await in transaction");
    }
    for ag in a {
        let (_, queue, _) = agent_cells(ag);
        let mut pause = 1u64;
        while truthy(&items(&c_deref(&[queue.clone()]))[0]) {
            std::thread::sleep(std::time::Duration::from_micros(pause));
            pause = (pause * 2).min(2000);
        }
    }
    V::Nil
}

pub fn c_await_for(a: &[V]) -> V {
    c_await(&a[1..]);
    V::Bool(true)
}

pub fn c_agent_error(a: &[V]) -> V {
    c_deref(&[agent_cells(&a[0]).2])
}

pub fn c_restart_agent(a: &[V]) -> V {
    let (state, _, error) = agent_cells(&a[0]);
    c_reset_B(&[error, V::Nil]);
    c_reset_B(&[state, a[1].clone()])
}

pub fn c_shutdown_agents(_a: &[V]) -> V {
    V::Nil
}

// ---- parallel sequences

fn parallelism() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()) + 2
}

// Runs the calls in parallel, returning the results in order.
fn parallel_calls(thunks: Vec<V>) -> Vec<V> {
    let futs: Vec<V> = thunks.into_iter().map(|t| c_rt_future(&[t])).collect();
    futs.iter().map(|f| c_deref(&[f.clone()])).collect()
}

// (pmap f coll...) realizes a window of results ahead, in parallel.
pub fn c_pmap(a: &[V]) -> V {
    let f = a[0].clone();
    let colls: Vec<V> = a[1..].to_vec();
    pmap_window(f, colls)
}

fn pmap_window(f: V, colls: Vec<V>) -> V {
    lazy_step(move || {
        let mut thunks = Vec::new();
        let mut cur = colls;
        'fill: while thunks.len() < parallelism() {
            let mut firsts = Vec::new();
            let mut rests = Vec::new();
            for c in &cur {
                match seq_step(c) {
                    Some((x, rest)) => {
                        firsts.push(x);
                        rests.push(rest);
                    }
                    None => break 'fill,
                }
            }
            let g = f.clone();
            thunks.push(fnv(move |_| call(&g, &firsts)));
            cur = rests;
        }
        if thunks.is_empty() {
            return None;
        }
        let results = parallel_calls(thunks);
        seq_step(&lazy_concat(vec![pmap_window(f, cur)], 0, listv(results)))
    })
}

pub fn c_pcalls(a: &[V]) -> V {
    listv(parallel_calls(a.to_vec()))
}

// ---- more core functions ------------------------------------------------------

pub fn c_trampoline(a: &[V]) -> V {
    let mut r = call(&a[0], &a[1..]);
    while let V::Fn(_) = r {
        r = call(&r, &[]);
    }
    r
}

pub fn c_some_fn(a: &[V]) -> V {
    let fs = a.to_vec();
    fnv(move |xs: &[V]| {
        let mut last = V::Nil;
        for x in xs {
            for f in &fs {
                last = call(f, &[x.clone()]);
                if truthy(&last) {
                    return last;
                }
            }
        }
        last
    })
}

pub fn c_every_pred(a: &[V]) -> V {
    let fs = a.to_vec();
    fnv(move |xs: &[V]| V::Bool(xs.iter().all(|x| fs.iter().all(|f| truthy(&call(f, &[x.clone()]))))))
}

pub fn c_fnil(a: &[V]) -> V {
    let f = a[0].clone();
    let defaults = a[1..].to_vec();
    fnv(move |xs: &[V]| {
        let args: Vec<V> = xs
            .iter()
            .enumerate()
            .map(|(i, x)| match (x, defaults.get(i)) {
                (V::Nil, Some(d)) => d.clone(),
                _ => x.clone(),
            })
            .collect();
        call(&f, &args)
    })
}

fn key_extreme(a: &[V], want: Ordering) -> V {
    let mut best = a[1].clone();
    let mut best_k = call(&a[0], &[best.clone()]);
    for x in &a[2..] {
        let k = call(&a[0], &[x.clone()]);
        let o = compare(&k, &best_k);
        if o == want || o == Ordering::Equal {
            best = x.clone();
            best_k = k;
        }
    }
    best
}

pub fn c_max_key(a: &[V]) -> V {
    key_extreme(a, Ordering::Greater)
}

pub fn c_min_key(a: &[V]) -> V {
    key_extreme(a, Ordering::Less)
}

pub fn c_reductions(a: &[V]) -> V {
    let (mut acc, xs) = if a.len() == 2 {
        let xs = items(&a[1]);
        if xs.is_empty() {
            return listv(vec![call(&a[0], &[])]);
        }
        (xs[0].clone(), xs[1..].to_vec())
    } else {
        (a[1].clone(), items(&a[2]))
    };
    let mut out = vec![acc.clone()];
    for x in xs {
        acc = call(&a[0], &[acc, x]);
        if truthy(&c_reduced_Q(&[acc.clone()])) {
            out.push(c_unreduced(&[acc]));
            return listv(out);
        }
        out.push(acc.clone());
    }
    listv(out)
}

pub fn c_dedupe(a: &[V]) -> V {
    if a.is_empty() { return xf_distinct(true); }
    let mut out: Vec<V> = Vec::new();
    for x in items(&a[0]) {
        if out.last().map_or(true, |y| !eq(y, &x)) {
            out.push(x);
        }
    }
    listv(out)
}

pub fn c_take_last(a: &[V]) -> V {
    let xs = items(&a[1]);
    let n = (to_i64(&a[0]).max(0) as usize).min(xs.len());
    if n == 0 { V::Nil } else { listv(xs[xs.len() - n..].to_vec()) }
}

pub fn c_drop_last(a: &[V]) -> V {
    let (n, coll) = if a.len() == 1 { (1, &a[0]) } else { (to_i64(&a[0]).max(0) as usize, &a[1]) };
    let xs = items(coll);
    listv(xs[..xs.len().saturating_sub(n)].to_vec())
}

pub fn c_butlast(a: &[V]) -> V {
    let xs = items(&a[0]);
    if xs.len() <= 1 { V::Nil } else { listv(xs[..xs.len() - 1].to_vec()) }
}

pub fn c_rseq(a: &[V]) -> V {
    let xs = items(&a[0]);
    if xs.is_empty() { V::Nil } else { c_reverse(a) }
}

pub fn c_subvec(a: &[V]) -> V {
    let xs = items(&a[0]);
    let start = to_i64(&a[1]).max(0) as usize;
    let end = a.get(2).map_or(xs.len(), |e| to_i64(e).max(0) as usize);
    if start > end || end > xs.len() {
        fail("Index out of bounds");
    }
    vecv(xs[start..end].to_vec())
}

pub fn c_run_B(a: &[V]) -> V {
    let mut cur = a[1].clone();
    while let Some((x, rest)) = seq_step(&cur) {
        call(&a[0], &[x]);
        cur = rest;
    }
    V::Nil
}

// Sorted maps and sets stay sorted under assoc, conj, dissoc and disj.
fn sorted_map_of(order: V, kvs: &[V]) -> V {
    let pairs: Vec<(V, V)> = kvs.chunks(2).map(|c| (c[0].clone(), c.get(1).cloned().unwrap_or(V::Nil))).collect();
    V::Map(Rc::new(PMap::sorted_from_pairs(order, pairs)))
}

pub fn c_sorted_map(a: &[V]) -> V {
    sorted_map_of(V::Nil, a)
}

pub fn c_sorted_map_by(a: &[V]) -> V {
    sorted_map_of(a[0].clone(), &a[1..])
}

pub fn c_sorted_set(a: &[V]) -> V {
    V::Set(Rc::new(PSet::sorted_from_vec(V::Nil, a.to_vec())))
}

pub fn c_sorted_set_by(a: &[V]) -> V {
    V::Set(Rc::new(PSet::sorted_from_vec(a[0].clone(), a[1..].to_vec())))
}

pub fn c_sorted_Q(a: &[V]) -> V {
    V::Bool(match &a[0] {
        V::Map(m) => m.order().is_some(),
        V::Set(x) => x.order().is_some(),
        _ => false,
    })
}

// (subseq sc test key) and (subseq sc start-test start end-test end), where
// the tests are <, <=, > and >=.
fn sub_range(a: &[V], reverse: bool) -> V {
    let (order, entries): (V, Vec<V>) = match &a[0] {
        V::Map(m) => (m.order().cloned().unwrap_or(V::Nil), m.iter().map(|(k, v)| vecv(vec![k.clone(), v.clone()])).collect()),
        V::Set(x) => (x.order().cloned().unwrap_or(V::Nil), x.iter().cloned().collect()),
        _ => fail("subseq expects a sorted collection"),
    };
    let key_of = |e: &V| match (&a[0], e) {
        (V::Map(_), V::Vector(kv)) => kv[0].clone(),
        _ => e.clone(),
    };
    let tests: Vec<(V, V)> = a[1..].chunks(2).map(|c| (c[0].clone(), c[1].clone())).collect();
    let mut out: Vec<V> = entries
        .into_iter()
        .filter(|e| {
            let k = key_of(e);
            tests.iter().all(|(t, bound)| {
                let o = order_cmp(&order, &k, bound) as i64;
                truthy(&call(t, &[V::Int(o), V::Int(0)]))
            })
        })
        .collect();
    if reverse {
        out.reverse();
    }
    if out.is_empty() { V::Nil } else { listv(out) }
}

pub fn c_subseq(a: &[V]) -> V {
    sub_range(a, false)
}

pub fn c_rsubseq(a: &[V]) -> V {
    sub_range(a, true)
}

pub fn c_reversible_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Vector(_)))
}

pub fn c_seqable_Q(a: &[V]) -> V {
    V::Bool(matches!(
        a[0],
        V::Nil | V::Str(_) | V::Vector(_) | V::List(_) | V::Map(_) | V::Set(_) | V::Lazy(_)
    ) || matches!(&a[0], V::Obj(o) if o.kind == ObjKind::Eduction) || is_record(&a[0]))
}

pub fn c_associative_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Map(_) | V::Vector(_)) || is_record(&a[0]))
}

pub fn c_counted_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Map(_) | V::Vector(_) | V::List(_) | V::Set(_)) || is_record(&a[0]))
}

pub fn c_sequential_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Vector(_) | V::List(_) | V::Lazy(_)))
}

pub fn c_ifn_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Fn(_) | V::Kw(_) | V::Sym(_) | V::Map(_) | V::Set(_) | V::Vector(_)))
}

pub fn c_bit_and(a: &[V]) -> V {
    V::Int(a.iter().map(to_i64).fold(-1, |x, y| x & y))
}

pub fn c_bit_or(a: &[V]) -> V {
    V::Int(a.iter().map(to_i64).fold(0, |x, y| x | y))
}

pub fn c_bit_xor(a: &[V]) -> V {
    V::Int(a.iter().map(to_i64).fold(0, |x, y| x ^ y))
}

pub fn c_bit_not(a: &[V]) -> V {
    V::Int(!to_i64(&a[0]))
}

pub fn c_bit_shift_left(a: &[V]) -> V {
    V::Int(to_i64(&a[0]).wrapping_shl(to_i64(&a[1]) as u32))
}

pub fn c_bit_shift_right(a: &[V]) -> V {
    V::Int(to_i64(&a[0]).wrapping_shr(to_i64(&a[1]) as u32))
}

pub fn c_long(a: &[V]) -> V {
    V::Int(to_i64(&a[0]))
}

pub fn c_int(a: &[V]) -> V {
    match &a[0] {
        V::Char(c) => V::Int(*c as i64),
        other => V::Int(to_i64(other)),
    }
}

pub fn c_double(a: &[V]) -> V {
    V::Float(num(&a[0]))
}

pub fn c_float(a: &[V]) -> V {
    V::Float(num(&a[0]))
}

pub fn c_parse_long(a: &[V]) -> V {
    disp(&a[0]).trim().parse::<i64>().map(V::Int).unwrap_or(V::Nil)
}

pub fn c_parse_double(a: &[V]) -> V {
    disp(&a[0]).trim().parse::<f64>().map(V::Float).unwrap_or(V::Nil)
}

pub fn c_parse_boolean(a: &[V]) -> V {
    match disp(&a[0]).as_str() {
        "true" => V::Bool(true),
        "false" => V::Bool(false),
        _ => V::Nil,
    }
}

thread_local! {
    static RNG: std::cell::Cell<u64> = std::cell::Cell::new({
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        t ^ 0x9E37_79B9_7F4A_7C15 ^ (std::process::id() as u64).rotate_left(32)
    });
}

fn next_random() -> u64 {
    RNG.with(|r| {
        // xorshift64*
        let mut x = r.get();
        if x == 0 {
            x = 0x2545_F491_4F6C_DD1D;
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        r.set(x);
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    })
}

pub fn c_rand(a: &[V]) -> V {
    let x = (next_random() >> 11) as f64 / (1u64 << 53) as f64;
    V::Float(if a.is_empty() { x } else { x * num(&a[0]) })
}

pub fn c_rand_int(a: &[V]) -> V {
    let n = to_i64(&a[0]);
    if n <= 0 {
        return V::Int(0);
    }
    V::Int((next_random() % n as u64) as i64)
}

pub fn c_rand_nth(a: &[V]) -> V {
    let xs = items(&a[0]);
    if xs.is_empty() {
        fail("rand-nth of an empty collection");
    }
    xs[(next_random() % xs.len() as u64) as usize].clone()
}

pub fn c_shuffle(a: &[V]) -> V {
    let mut xs = items(&a[0]);
    for i in (1..xs.len()).rev() {
        let j = (next_random() % (i as u64 + 1)) as usize;
        xs.swap(i, j);
    }
    vecv(xs)
}

pub fn c_random_uuid(_a: &[V]) -> V {
    let hi = next_random();
    let lo = next_random();
    let hex = format!("{:016x}{:016x}", hi, lo);
    s(&format!(
        "{}-{}-4{}-{}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        ["8", "9", "a", "b"][(lo % 4) as usize],
        &hex[17..20],
        &hex[20..32]
    ))
}

// Arrays are mutable vectors held in an atom.
pub fn c_into_array(a: &[V]) -> V {
    c_atom(&[vecv(items(a.last().unwrap_or(&V::Nil)))])
}

pub fn c_make_array(a: &[V]) -> V {
    let n = to_i64(a.last().unwrap_or(&V::Int(0))).max(0);
    c_atom(&[vecv((0..n).map(|_| V::Nil).collect())])
}

pub fn c_aget(a: &[V]) -> V {
    let mut cur = a[0].clone();
    for i in &a[1..] {
        let xs = match &cur {
            V::Atom(c) => c.borrow().clone(),
            other => other.clone(),
        };
        cur = c_nth(&[xs, i.clone()]);
    }
    cur
}

pub fn c_aset(a: &[V]) -> V {
    let target = if a.len() > 3 { c_aget(&a[..a.len() - 2]) } else { a[0].clone() };
    let i = a[a.len() - 2].clone();
    let v = a[a.len() - 1].clone();
    match &target {
        V::Atom(c) => {
            let new = c_assoc(&[c.borrow().clone(), i, v.clone()]);
            *c.borrow_mut() = new;
            v
        }
        _ => fail("aset expects an array"),
    }
}

pub fn c_alength(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => c_count(&[c.borrow().clone()]),
        other => c_count(&[other.clone()]),
    }
}

// ---- regular expressions ----------------------------------------------------
// A backtracking engine for the common Java-style regex syntax: literals,
// escapes (\d \w \s \b and their negations, \n \t \r, \1 back references),
// classes [a-z] [^...], `.`, anchors ^ $, groups (...) (?:...), alternation
// a|b, the quantifiers * + ? {n} {n,} {n,m} with lazy forms (*? and so on),
// and a leading (?i) for case-insensitive matching. A pattern is a Regex
// object; its parsed form is cached by source text.

enum Re {
    Char(char),
    Any,
    Class(Vec<(char, char)>, bool),
    Start,
    End,
    WordBoundary(bool),
    Group(Box<Re>, Option<usize>),
    Alt(Vec<Re>),
    Cat(Vec<Re>),
    Rep(Box<Re>, usize, usize, bool),
    BackRef(usize),
}

pub struct Regex {
    re: Re,
    groups: usize,
    icase: bool,
}

type Caps = Vec<Option<(usize, usize)>>;

struct ReParser<'a> {
    cs: &'a [char],
    i: usize,
    groups: usize,
}

const DIGITS: &[(char, char)] = &[('0', '9')];
const WORD: &[(char, char)] = &[('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')];
const SPACE: &[(char, char)] = &[(' ', ' '), ('\t', '\r')];

impl<'a> ReParser<'a> {
    fn peek(&self) -> Option<char> {
        self.cs.get(self.i).copied()
    }

    fn alt(&mut self) -> Re {
        let mut alts = vec![self.cat()];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.cat());
        }
        if alts.len() == 1 { alts.pop().unwrap() } else { Re::Alt(alts) }
    }

    fn cat(&mut self) -> Re {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom();
            items.push(self.quantified(atom));
        }
        Re::Cat(items)
    }

    fn number(&mut self) -> Option<usize> {
        let start = self.i;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.i += 1;
        }
        self.cs[start..self.i].iter().collect::<String>().parse().ok()
    }

    fn quantified(&mut self, atom: Re) -> Re {
        let (min, max) = match self.peek() {
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            Some('?') => (0, 1),
            Some('{') => {
                let save = self.i;
                self.i += 1;
                let Some(min) = self.number() else {
                    self.i = save;
                    return atom;
                };
                let max = if self.peek() == Some(',') {
                    self.i += 1;
                    self.number().unwrap_or(usize::MAX)
                } else {
                    min
                };
                if self.peek() != Some('}') {
                    self.i = save;
                    return atom;
                }
                (min, max)
            }
            _ => return atom,
        };
        self.i += 1;
        let greedy = if self.peek() == Some('?') {
            self.i += 1;
            false
        } else {
            if self.peek() == Some('+') {
                self.i += 1; // possessive: treated as greedy
            }
            true
        };
        Re::Rep(Box::new(atom), min, max, greedy)
    }

    fn escape(&mut self, in_class: bool) -> Result<Re, char> {
        let c = self.peek().unwrap_or('\\');
        self.i += 1;
        Ok(match c {
            'd' => Re::Class(DIGITS.to_vec(), false),
            'D' => Re::Class(DIGITS.to_vec(), true),
            'w' => Re::Class(WORD.to_vec(), false),
            'W' => Re::Class(WORD.to_vec(), true),
            's' => Re::Class(SPACE.to_vec(), false),
            'S' => Re::Class(SPACE.to_vec(), true),
            'b' if !in_class => Re::WordBoundary(true),
            'B' if !in_class => Re::WordBoundary(false),
            'A' if !in_class => Re::Start,
            'z' | 'Z' if !in_class => Re::End,
            '1'..='9' if !in_class => Re::BackRef(c as usize - '0' as usize),
            'n' => return Err('\n'),
            't' => return Err('\t'),
            'r' => return Err('\r'),
            'f' => return Err('\x0c'),
            '0' => return Err('\0'),
            'u' => {
                let hex: String = self.cs[self.i..(self.i + 4).min(self.cs.len())].iter().collect();
                self.i += hex.len();
                return Err(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('?'));
            }
            other => return Err(other),
        })
    }

    fn class(&mut self) -> Re {
        let neg = self.peek() == Some('^');
        if neg {
            self.i += 1;
        }
        let mut ranges = Vec::new();
        let mut first = true;
        while let Some(c) = self.peek() {
            if c == ']' && !first {
                self.i += 1;
                break;
            }
            first = false;
            self.i += 1;
            let lo = if c == '\\' {
                match self.escape(true) {
                    Ok(Re::Class(rs, false)) => {
                        ranges.extend(rs);
                        continue;
                    }
                    Ok(Re::Class(rs, true)) => {
                        // A negated class inside brackets: add its complement.
                        let mut prev = '\0';
                        let mut sorted = rs.clone();
                        sorted.sort();
                        for (a, b) in sorted {
                            if a > prev {
                                ranges.push((prev, char::from_u32(a as u32 - 1).unwrap_or(prev)));
                            }
                            prev = char::from_u32(b as u32 + 1).unwrap_or(b);
                        }
                        ranges.push((prev, char::MAX));
                        continue;
                    }
                    Ok(_) => continue,
                    Err(ch) => ch,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.cs.get(self.i + 1).is_some_and(|&n| n != ']') {
                self.i += 1;
                let mut hi = self.peek().unwrap();
                self.i += 1;
                if hi == '\\' {
                    hi = match self.escape(true) {
                        Err(ch) => ch,
                        Ok(_) => hi,
                    };
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Re::Class(ranges, neg)
    }

    fn atom(&mut self) -> Re {
        let c = self.peek().unwrap();
        self.i += 1;
        match c {
            '.' => Re::Any,
            '^' => Re::Start,
            '$' => Re::End,
            '[' => self.class(),
            '\\' => match self.escape(false) {
                Ok(re) => re,
                Err(ch) => Re::Char(ch),
            },
            '(' => {
                let index = if self.peek() == Some('?') {
                    // (?:...) and lookalikes are non-capturing groups.
                    self.i += 1;
                    while matches!(self.peek(), Some(c) if c != ':' && c != ')') {
                        self.i += 1;
                    }
                    if self.peek() == Some(':') {
                        self.i += 1;
                    }
                    None
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                let inner = self.alt();
                if self.peek() == Some(')') {
                    self.i += 1;
                }
                Re::Group(Box::new(inner), index)
            }
            other => Re::Char(other),
        }
    }
}

fn re_compile(src: &str) -> Rc<Regex> {
    thread_local! {
        static CACHE: RefCell<std::collections::HashMap<String, Rc<Regex>>> = RefCell::new(std::collections::HashMap::new());
    }
    if let Some(r) = CACHE.with(|c| c.borrow().get(src).cloned()) {
        return r;
    }
    let cs: Vec<char> = src.chars().collect();
    let (icase, start) = if src.starts_with("(?i)") { (true, 4) } else { (false, 0) };
    let mut p = ReParser { cs: &cs, i: start, groups: 0 };
    let mut re = p.alt();
    while p.i < cs.len() {
        // An unmatched ')' is taken literally.
        p.i += 1;
        let rest = p.alt();
        re = Re::Cat(vec![re, Re::Char(')'), rest]);
    }
    let r = Rc::new(Regex { re, groups: p.groups, icase });
    CACHE.with(|c| c.borrow_mut().insert(src.to_string(), r.clone()));
    r
}

fn re_char_eq(a: char, b: char, icase: bool) -> bool {
    a == b || (icase && a.to_lowercase().eq(b.to_lowercase()))
}

fn re_in_class(rs: &[(char, char)], neg: bool, c: char, icase: bool) -> bool {
    let hit = |c: char| rs.iter().any(|(lo, hi)| *lo <= c && c <= *hi);
    let found = hit(c) || (icase && (c.to_lowercase().any(hit) || c.to_uppercase().any(hit)));
    found != neg
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

// Matches `re` at s[i..], calling `k` with each possible end position until
// it returns true.
fn re_m(re: &Re, s: &[char], i: usize, caps: &mut Caps, ic: bool, k: &mut dyn FnMut(usize, &mut Caps) -> bool) -> bool {
    match re {
        Re::Char(c) => i < s.len() && re_char_eq(s[i], *c, ic) && k(i + 1, caps),
        Re::Any => i < s.len() && s[i] != '\n' && k(i + 1, caps),
        Re::Class(rs, neg) => i < s.len() && re_in_class(rs, *neg, s[i], ic) && k(i + 1, caps),
        Re::Start => i == 0 && k(i, caps),
        Re::End => i == s.len() && k(i, caps),
        Re::WordBoundary(want) => {
            let before = i > 0 && is_word(s[i - 1]);
            let after = i < s.len() && is_word(s[i]);
            (before != after) == *want && k(i, caps)
        }
        Re::BackRef(n) => match caps.get(*n).copied().flatten() {
            Some((a, b)) => {
                let len = b - a;
                i + len <= s.len() && (0..len).all(|j| re_char_eq(s[i + j], s[a + j], ic)) && k(i + len, caps)
            }
            None => k(i, caps),
        },
        Re::Group(inner, None) => re_m(inner, s, i, caps, ic, k),
        Re::Group(inner, Some(n)) => {
            let n = *n;
            let old = caps[n];
            let ok = re_m(inner, s, i, caps, ic, &mut |j, caps: &mut Caps| {
                let prev = caps[n];
                caps[n] = Some((i, j));
                if k(j, caps) {
                    return true;
                }
                caps[n] = prev;
                false
            });
            if !ok {
                caps[n] = old;
            }
            ok
        }
        Re::Alt(alts) => alts.iter().any(|a| re_m(a, s, i, caps, ic, k)),
        Re::Cat(items) => re_cat(items, s, i, caps, ic, k),
        Re::Rep(inner, min, max, greedy) => re_rep(inner, *min, *max, *greedy, 0, s, i, caps, ic, k),
    }
}

fn re_cat(items: &[Re], s: &[char], i: usize, caps: &mut Caps, ic: bool, k: &mut dyn FnMut(usize, &mut Caps) -> bool) -> bool {
    match items.split_first() {
        None => k(i, caps),
        Some((first, rest)) => re_m(first, s, i, caps, ic, &mut |j, caps: &mut Caps| re_cat(rest, s, j, caps, ic, k)),
    }
}

#[allow(clippy::too_many_arguments)]
fn re_rep(
    inner: &Re,
    min: usize,
    max: usize,
    greedy: bool,
    count: usize,
    s: &[char],
    i: usize,
    caps: &mut Caps,
    ic: bool,
    k: &mut dyn FnMut(usize, &mut Caps) -> bool,
) -> bool {
    let more = |caps: &mut Caps, k: &mut dyn FnMut(usize, &mut Caps) -> bool| {
        count < max
            && re_m(inner, s, i, caps, ic, &mut |j, caps: &mut Caps| {
                // An empty iteration past the minimum would loop forever.
                (j != i || count < min) && re_rep(inner, min, max, greedy, count + 1, s, j, caps, ic, k)
            })
    };
    if greedy {
        more(caps, k) || (count >= min && k(i, caps))
    } else {
        (count >= min && k(i, caps)) || more(caps, k)
    }
}

// The first match at or after `from`: the capture spans, group 0 first.
fn re_exec(r: &Regex, s: &[char], from: usize) -> Option<Caps> {
    for start in from..=s.len() {
        let mut caps: Caps = vec![None; r.groups + 1];
        let mut end = None;
        if re_m(&r.re, s, start, &mut caps, r.icase, &mut |j, _| {
            end = Some(j);
            true
        }) {
            caps[0] = Some((start, end.unwrap()));
            return Some(caps);
        }
    }
    None
}

fn re_full(r: &Regex, s: &[char]) -> Option<Caps> {
    let mut caps: Caps = vec![None; r.groups + 1];
    let n = s.len();
    if re_m(&r.re, s, 0, &mut caps, r.icase, &mut |j, _| j == n) {
        caps[0] = Some((0, n));
        Some(caps)
    } else {
        None
    }
}

// A match as Clojure returns it: the matched text, or a vector of the text
// and each group (nil when a group took no part).
fn re_result(r: &Regex, s: &[char], caps: &Caps) -> V {
    let text = |c: &Option<(usize, usize)>| match c {
        Some((a, b)) => V::Str(Rc::from(s[*a..*b].iter().collect::<String>())),
        None => V::Nil,
    };
    if r.groups == 0 {
        text(&caps[0])
    } else {
        vecv(caps.iter().map(text).collect())
    }
}

fn re_all(r: &Regex, s: &[char]) -> Vec<Caps> {
    let mut out = Vec::new();
    let mut i = 0;
    while i <= s.len() {
        let Some(caps) = re_exec(r, s, i) else { break };
        let (a, b) = caps[0].unwrap();
        i = if b > a { b } else { b + 1 };
        out.push(caps);
    }
    out
}

fn regex_of(v: &V) -> Rc<Regex> {
    re_compile(&regex_source(v))
}

fn regex_source(v: &V) -> String {
    match v {
        V::Obj(o) if o.kind == ObjKind::Regex => disp(&obj_field(o, "source")),
        other => disp(other),
    }
}

fn is_regex(v: &V) -> bool {
    matches!(v, V::Obj(o) if o.kind == ObjKind::Regex)
}

pub fn c_re_pattern(a: &[V]) -> V {
    if is_regex(&a[0]) {
        return a[0].clone();
    }
    obj(ObjKind::Regex, "java.util.regex.Pattern", vec![(kw("source"), s(&disp(&a[0])))], Vec::new(), Vec::new())
}

pub fn c_regexp_Q(a: &[V]) -> V {
    V::Bool(is_regex(&a[0]))
}

pub fn c_re_quote_replacement(a: &[V]) -> V {
    s(&disp(&a[0]).replace('\\', "\\\\").replace('$', "\\$"))
}

pub fn c_re_seq(a: &[V]) -> V {
    let r = regex_of(&a[0]);
    let cs: Vec<char> = disp(&a[1]).chars().collect();
    let ms: Vec<V> = re_all(&r, &cs).iter().map(|c| re_result(&r, &cs, c)).collect();
    if ms.is_empty() { V::Nil } else { listv(ms) }
}

pub fn c_re_find(a: &[V]) -> V {
    let r = regex_of(&a[0]);
    let cs: Vec<char> = disp(&a[1]).chars().collect();
    re_exec(&r, &cs, 0).map_or(V::Nil, |c| re_result(&r, &cs, &c))
}

pub fn c_re_matches(a: &[V]) -> V {
    let r = regex_of(&a[0]);
    let cs: Vec<char> = disp(&a[1]).chars().collect();
    re_full(&r, &cs).map_or(V::Nil, |c| re_result(&r, &cs, &c))
}

// The replacement for one match: a function of the match, or a string where
// $n names a group and \x stands for x.
fn re_replacement(r: &Regex, cs: &[char], caps: &Caps, rep: &V) -> String {
    if let V::Fn(_) = rep {
        return disp(&call(rep, &[re_result(r, cs, caps)]));
    }
    let tpl: Vec<char> = disp(rep).chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < tpl.len() {
        match tpl[i] {
            '\\' if i + 1 < tpl.len() => {
                out.push(tpl[i + 1]);
                i += 2;
            }
            '$' if i + 1 < tpl.len() && tpl[i + 1].is_ascii_digit() => {
                let n = tpl[i + 1] as usize - '0' as usize;
                if let Some(Some((a, b))) = caps.get(n) {
                    out.extend(&cs[*a..*b]);
                }
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn re_replace(text: &str, pattern: &V, rep: &V, first_only: bool) -> String {
    let r = regex_of(pattern);
    let cs: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut last = 0;
    let mut all = re_all(&r, &cs);
    if first_only {
        all.truncate(1);
    }
    for caps in &all {
        let (a, b) = caps[0].unwrap();
        out.extend(&cs[last..a]);
        out.push_str(&re_replacement(&r, &cs, caps, rep));
        last = b;
    }
    out.extend(&cs[last..]);
    out
}

fn re_split(text: &str, pattern: &V, limit: Option<usize>) -> Vec<V> {
    let r = regex_of(pattern);
    let cs: Vec<char> = text.chars().collect();
    let mut parts = Vec::new();
    let mut last = 0;
    for caps in re_all(&r, &cs) {
        if limit.is_some_and(|n| parts.len() + 1 >= n) {
            break;
        }
        let (a, b) = caps[0].unwrap();
        if b == 0 {
            continue; // an empty match at the start splits nothing
        }
        if a == b && a >= cs.len() {
            break;
        }
        parts.push(s(&cs[last..a].iter().collect::<String>()));
        last = b;
    }
    parts.push(s(&cs[last..].iter().collect::<String>()));
    if limit.is_none() {
        // Like Java, drop trailing empty strings.
        while parts.len() > 1 && matches!(parts.last(), Some(V::Str(x)) if x.is_empty()) {
            parts.pop();
        }
    }
    parts
}

pub fn c_namespace_munge(a: &[V]) -> V {
    s(&disp(&a[0]).replace('-', "_"))
}

pub fn c_namespace(a: &[V]) -> V {
    match &a[0] {
        V::Kw(x) | V::Sym(x) => match x.rsplit_once('/') {
            Some((ns, _)) => s(ns),
            None => V::Nil,
        },
        _ => V::Nil,
    }
}

pub fn c_interleave(a: &[V]) -> V {
    let cols: Vec<Vec<V>> = a.iter().map(items).collect();
    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..n {
        for c in &cols {
            out.push(c[i].clone());
        }
    }
    listv(out)
}

pub fn c_interpose(a: &[V]) -> V {
    if a.len() == 1 {
        let separator = a[0].clone();
        return xf_state(|| false, move |rf, started, args| {
            let result = if started.replace(true) {
                let result = call(rf, &[args[0].clone(), separator.clone()]);
                if truthy(&c_reduced_Q(std::slice::from_ref(&result))) {
                    return result;
                }
                result
            } else {
                args[0].clone()
            };
            call(rf, &[result, args[1].clone()])
        });
    }
    let mut out = Vec::new();
    for (i, x) in items(&a[1]).into_iter().enumerate() {
        if i > 0 {
            out.push(a[0].clone());
        }
        out.push(x);
    }
    listv(out)
}

pub fn c_not_any_Q(a: &[V]) -> V {
    V::Bool(!truthy(&c_some(a)))
}

pub fn c_not_every_Q(a: &[V]) -> V {
    V::Bool(!truthy(&c_every_Q(a)))
}

pub fn c_select_keys(a: &[V]) -> V {
    let mut out = Vec::new();
    for k in items(&a[1]) {
        if let Some(v) = get_in(&a[0], &k) {
            out.push(k);
            out.push(v);
        }
    }
    mapv(out)
}

pub fn c_find(a: &[V]) -> V {
    match get_in(&a[0], &a[1]) {
        Some(v) if !matches!(a[0], V::Set(_)) => vecv(vec![a[1].clone(), v]),
        _ => V::Nil,
    }
}

pub fn c_key(a: &[V]) -> V {
    c_first(a)
}

pub fn c_val(a: &[V]) -> V {
    c_second(a)
}

pub fn c_merge_with(a: &[V]) -> V {
    let mut cur = V::Nil;
    for m in &a[1..] {
        let Some(entries) = map_entries(m) else { continue };
        if matches!(cur, V::Nil) {
            cur = V::Map(Rc::new(PMap::new()));
        }
        for (k, v) in entries.iter() {
            let nv = match get_in(&cur, k) {
                Some(old) => call(&a[0], &[old, v.clone()]),
                None => v.clone(),
            };
            cur = map_put(&cur, k.clone(), nv);
        }
    }
    cur
}

pub fn c_update_keys(a: &[V]) -> V {
    let mut out = Vec::new();
    for (k, v) in map_entries(&a[0]).unwrap_or_default() {
        out.push(call(&a[1], &[k]));
        out.push(v);
    }
    mapv(out)
}

pub fn c_update_vals(a: &[V]) -> V {
    let mut out = Vec::new();
    for (k, v) in map_entries(&a[0]).unwrap_or_default() {
        out.push(k);
        out.push(call(&a[1], &[v]));
    }
    mapv(out)
}

pub fn c_compare(a: &[V]) -> V {
    V::Int(match compare(&a[0], &a[1]) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}

pub fn c_nthnext(a: &[V]) -> V {
    c_seq(&[c_drop(&[a[1].clone(), a[0].clone()])])
}

pub fn c_nthrest(a: &[V]) -> V {
    c_drop(&[a[1].clone(), a[0].clone()])
}

pub fn c_split_at(a: &[V]) -> V {
    vecv(vec![c_take(a), c_drop(a)])
}

pub fn c_split_with(a: &[V]) -> V {
    vecv(vec![c_take_while(a), c_drop_while(a)])
}

pub fn c_partition_all(a: &[V]) -> V {
    let n = to_i64(&a[0]).max(1) as usize;
    if a.len() == 1 { return xf_partition(Some(n), None); }
    let (step, coll) = if a.len() > 2 { (to_i64(&a[1]).max(1) as usize, &a[2]) } else { (n, &a[1]) };
    let xs = items(coll);
    let mut out = Vec::new();
    let mut i = 0;
    while i < xs.len() {
        out.push(listv(xs[i..(i + n).min(xs.len())].to_vec()));
        i += step;
    }
    listv(out)
}

pub fn c_last_index_of(a: &[V]) -> V {
    let xs = items(&a[0]);
    V::Int(xs.iter().rposition(|x| eq(x, &a[1])).map_or(-1, |i| i as i64))
}

pub fn c_mapcat_indexed(a: &[V]) -> V {
    c_apply(&[fnv(c_concat), c_map_indexed(a)])
}

pub fn c_type(a: &[V]) -> V {
    s(&type_keys(&a[0])[0])
}

pub fn c_gensym(a: &[V]) -> V {
    thread_local!(static N: std::cell::Cell<u64> = std::cell::Cell::new(0));
    let n = N.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let prefix = a.first().map_or("G__".to_string(), disp);
    sym(&format!("{}{}", prefix, n))
}

pub fn c_print_str(a: &[V]) -> V {
    s(&a.iter().map(|x| pr(x, false)).collect::<Vec<_>>().join(" "))
}

pub fn c_println_str(a: &[V]) -> V {
    s(&format!("{}\n", disp(&c_print_str(a))))
}

pub fn c_prn_str(a: &[V]) -> V {
    s(&format!("{}\n", disp(&c_pr_str(a))))
}

pub fn c_newline(_a: &[V]) -> V {
    println!();
    V::Nil
}

pub fn c_flush(_a: &[V]) -> V {
    let _ = std::io::stdout().flush();
    V::Nil
}

pub fn c_char(a: &[V]) -> V {
    match &a[0] {
        V::Char(_) => a[0].clone(),
        other => char::from_u32(to_i64(other) as u32).map_or(V::Nil, V::Char),
    }
}

pub fn c_char_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Char(_)))
}

pub fn c_boolean_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Bool(_)))
}

pub fn c_double_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Float(_)))
}

pub fn c_float_Q(a: &[V]) -> V {
    c_double_Q(a)
}

pub fn c_nat_int_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(i) if i >= 0))
}

pub fn c_pos_int_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(i) if i > 0))
}

pub fn c_neg_int_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(i) if i < 0))
}

pub fn c_any_Q(_a: &[V]) -> V {
    V::Bool(true)
}

pub fn c_distinct_Q(a: &[V]) -> V {
    V::Bool(seq_cow(&setv(a.to_vec())).len() == a.len())
}

// ---- clojure.spec.alpha ---------------------------------------------------------
// A spec is a registered keyword, a predicate (a function or set), or a map
// tagged with :clojure.spec.alpha/op. The compiler wraps the predicate
// arguments of spec forms as (rt-spec-pred 'form f), so explanations can show
// the predicate's source, and generators can be found for named predicates.
//
// Supported: def, and, or, nilable, keys (:req :opt :req-un :opt-un), merge,
// coll-of / every (:kind :count :min-count :max-count :distinct), map-of,
// tuple, int-in, double-in, spec, cat, alt, *, +, ?, valid?, conform,
// unform (partly), explain, explain-str, explain-data, assert, fdef, get-spec,
// form, describe, gen, exercise, with-gen; clojure.spec.gen.alpha sample,
// generate, elements, return, fmap, such-that, one-of, choose, vector, tuple
// and the type generators; clojure.spec.test.alpha check.

static SPECS: Global<Vec<(V, V)>> = Global::new(|| RefCell::new(Vec::new()));

const SPEC_NS: &str = "clojure.spec.alpha";
static spec__STcoll_check_limit_ST_VAR: Var = Var::new(|| RefCell::new(V::Int(101)));
static spec__STcoll_error_limit_ST_VAR: Var = Var::new(|| RefCell::new(V::Int(20)));
static spec__STfspec_iterations_ST_VAR: Var = Var::new(|| RefCell::new(V::Int(21)));
static SPEC_CHECK_ASSERTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn spec__STcoll_check_limit_ST(_a: &[V]) -> V {
    spec__STcoll_check_limit_ST_VAR.with(|v| v.borrow().clone())
}

pub fn spec__STcoll_error_limit_ST(_a: &[V]) -> V {
    spec__STcoll_error_limit_ST_VAR.with(|v| v.borrow().clone())
}

pub fn spec__STfspec_iterations_ST(_a: &[V]) -> V {
    spec__STfspec_iterations_ST_VAR.with(|v| v.borrow().clone())
}

fn skw(name: &str) -> V {
    kw(&format!("{}/{}", SPEC_NS, name))
}

fn spec_lookup(k: &V) -> Option<V> {
    SPECS.with(|r| r.borrow().iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone()))
}

fn spec_resolve(spec: &V) -> V {
    match spec {
        V::Kw(_) | V::Sym(_) => match spec_lookup(spec) {
            Some(v) => spec_resolve(&v),
            None => fail(&format!("Unable to resolve spec: {}", pr(spec, true))),
        },
        _ => spec.clone(),
    }
}

fn spec_tag(spec: &V) -> Option<String> {
    match spec {
        V::Map(m) => match m.get(&skw("op")) {
            Some(V::Kw(op)) => Some(op.to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn sf(spec: &V, k: &str) -> V {
    c_get(&[spec.clone(), kw(k)])
}

fn spec_invalid() -> V {
    skw("invalid")
}

fn multi_spec_pred(spec: &V, value: &V) -> (V, Option<V>) {
    let multi = multi_dispatch(&sf(spec, "multi"));
    let args = std::slice::from_ref(value);
    let key = call(&multi.dispatch, args);
    let pred = multi.method(&key).map(|method| call(&method, args))
        .filter(|pred| truthy(pred));
    (key, pred)
}

fn is_invalid(v: &V) -> bool {
    eq(v, &spec_invalid())
}

fn spec_op(op: &str, rest: Vec<V>) -> V {
    let mut xs = vec![skw("op"), kw(op)];
    xs.extend(rest);
    mapv(xs)
}

const REGEX_OPS: &[&str] = &["cat", "alt", "*", "+", "?", "&", "keys*"];

fn is_regex_op(spec: &V) -> bool {
    spec_tag(spec).is_some_and(|t| REGEX_OPS.contains(&t.as_str()))
}

// (rt-spec-pred 'form f): a predicate with its source form.
pub fn c_rt_spec_pred(a: &[V]) -> V {
    match &a[1] {
        V::Kw(_) => a[1].clone(),
        v if spec_tag(v).is_some() => a[1].clone(),
        f => spec_op("pred", vec![kw("form"), a[0].clone(), kw("fn"), f.clone()]),
    }
}

fn pred_form(spec: &V) -> V {
    match spec_tag(spec).as_deref() {
        Some("pred") => sf(spec, "form"),
        Some(_) => form_of(spec),
        None => match spec {
            V::Kw(_) | V::Set(_) => spec.clone(),
            _ => sym("fn"),
        },
    }
}

fn spec_conform_value(spec: &V, x: &V) -> V {
    let spec = spec_resolve(spec);
    if is_regex_op(&spec) {
        if !matches!(x, V::Vector(_) | V::List(_) | V::Lazy(_) | V::Nil) {
            return spec_invalid();
        }
        let xs = items(x);
        return match re_spec(&spec, &xs, 0).into_iter().find(|(_, n)| *n == xs.len()) {
            Some((v, _)) => v.unwrap_or_else(|| vecv(Vec::new())),
            None => spec_invalid(),
        };
    }
    match spec_tag(&spec).as_deref() {
        Some("pred") => {
            if truthy(&call(&sf(&spec, "fn"), &[x.clone()])) { x.clone() } else { spec_invalid() }
        }
        Some("conformer") => call(&spec_conformer_fn(&sf(&spec, "conform")), &[x.clone()]),
        Some("and") => {
            let mut cur = x.clone();
            for p in items(&sf(&spec, "specs")) {
                cur = spec_conform_value(&p, &cur);
                if is_invalid(&cur) {
                    return cur;
                }
            }
            cur
        }
        Some("or") => {
            for pair in items(&sf(&spec, "specs")).chunks(2) {
                let r = spec_conform_value(&pair[1], x);
                if !is_invalid(&r) {
                    return vecv(vec![pair[0].clone(), r]);
                }
            }
            spec_invalid()
        }
        Some("nilable") => {
            if matches!(x, V::Nil) { V::Nil } else { spec_conform_value(&sf(&spec, "spec"), x) }
        }
        Some("spec") | Some("with-gen") => spec_conform_value(&sf(&spec, "spec"), x),
        Some("multi-spec") => multi_spec_pred(&spec, x).1
            .map_or_else(spec_invalid, |pred| spec_conform_value(&pred, x)),
        Some("fspec") => {
            if !matches!(x, V::Fn(_)) {
                return spec_invalid();
            }
            let args_spec = sf(&spec, "args");
            let ret_spec = sf(&spec, "ret");
            let fn_spec = sf(&spec, "fn");
            for _ in 0..to_i64(&spec__STfspec_iterations_ST(&[])) {
                let args = gen_value(&args_spec, 0);
                let Ok(ret) = catch_clj(|| call(x, &items(&args))) else {
                    return spec_invalid();
                };
                let ret = if matches!(ret_spec, V::Nil) { ret } else { spec_conform_value(&ret_spec, &ret) };
                if is_invalid(&ret) {
                    return ret;
                }
                if !matches!(fn_spec, V::Nil) {
                    let pair = mapv(vec![
                        kw("args"), spec_conform_value(&args_spec, &args),
                        kw("ret"), ret,
                    ]);
                    if is_invalid(&spec_conform_value(&fn_spec, &pair)) {
                        return spec_invalid();
                    }
                }
            }
            x.clone()
        }
        Some("coll-of" | "every") => {
            if !coll_shape_ok(&spec, x) {
                return spec_invalid();
            }
            let pred = sf(&spec, "spec");
            if spec_tag(&spec).as_deref() == Some("every") {
                return if spec_sample_items(x)
                    .into_iter()
                    .all(|item| !is_invalid(&spec_conform_value(&pred, &item)))
                {
                    x.clone()
                } else {
                    spec_invalid()
                };
            }
            let mut out = Vec::new();
            for item in items(x) {
                let r = spec_conform_value(&pred, &item);
                if is_invalid(&r) {
                    return r;
                }
                out.push(r);
            }
            match x {
                V::Vector(_) => vecv(out),
                V::Set(_) => setv(out),
                V::Map(_) => c_into(&[mapv(Vec::new()), vecv(out)]),
                _ => listv(out),
            }
        }
        Some("map-of" | "every-kv") => {
            let Some(entries) = map_entries(x) else { return spec_invalid() };
            if !coll_shape_ok(&spec, x) {
                return spec_invalid();
            }
            let exhaustive = spec_tag(&spec).as_deref() == Some("map-of");
            let limit = if exhaustive {
                usize::MAX
            } else {
                to_i64(&spec__STcoll_check_limit_ST(&[])).max(0) as usize
            };
            let conform_keys = truthy(&sf(&spec, "conform-keys"));
            let kspec = sf(&spec, "kspec");
            let vspec = sf(&spec, "vspec");
            let mut out = Vec::new();
            for (k, v) in entries.into_iter().take(limit) {
                let ck = spec_conform_value(&kspec, &k);
                let cv = spec_conform_value(&vspec, &v);
                if is_invalid(&ck) || is_invalid(&cv) {
                    return spec_invalid();
                }
                if exhaustive {
                    out.push(if conform_keys { ck } else { k });
                    out.push(cv);
                }
            }
            if exhaustive { mapv(out) } else { x.clone() }
        }
        Some("tuple") => {
            let specs = items(&sf(&spec, "specs"));
            if !matches!(x, V::Vector(_)) || items(x).len() != specs.len() {
                return spec_invalid();
            }
            let mut out = Vec::new();
            for (p, item) in specs.iter().zip(items(x)) {
                let r = spec_conform_value(p, &item);
                if is_invalid(&r) {
                    return r;
                }
                out.push(r);
            }
            vecv(out)
        }
        Some("keys") => {
            if keys_problems(&spec, x, &[], &[], &[]).is_empty() {
                transform_keys(&spec, x, spec_conform_value)
            } else {
                spec_invalid()
            }
        }
        Some("merge") => {
            let mut conformed = mapv(Vec::new());
            for p in items(&sf(&spec, "specs")) {
                let mapped = spec_conform_value(&p, x);
                if is_invalid(&mapped) {
                    return spec_invalid();
                }
                conformed = c_merge(&[conformed, mapped]);
            }
            conformed
        }
        Some("int-in" | "inst-in") => {
            let args = [sf(&spec, "min"), sf(&spec, "max"), x.clone()];
            let valid = if spec_tag(&spec).as_deref() == Some("int-in") {
                spec_int_in_range_Q(&args)
            } else {
                spec_inst_in_range_Q(&args)
            };
            if truthy(&valid) { x.clone() } else { spec_invalid() }
        }
        Some("double-in") => {
            let V::Float(value) = x else { return spec_invalid() };
            let min = sf(&spec, "min");
            let max = sf(&spec, "max");
            let ok = !(value.is_nan() && matches!(sf(&spec, "NaN?"), V::Bool(false)))
                && !(value.is_infinite() && matches!(sf(&spec, "infinite?"), V::Bool(false)))
                && (matches!(min, V::Nil) || *value >= num(&min))
                && (matches!(max, V::Nil) || *value <= num(&max));
            if ok { x.clone() } else { spec_invalid() }
        }
        _ => {
            if truthy(&call(&spec, &[x.clone()])) { x.clone() } else { spec_invalid() }
        }
    }
}

fn key_name(key: &V, unqualified: bool) -> V {
    if unqualified { kw(&disp(&c_name(std::slice::from_ref(key)))) } else { key.clone() }
}

fn key_leaves(expr: &V, choose_branch: bool) -> Vec<V> {
    match expr {
        V::List(group) if !group.is_empty() => {
            let branches = &group[1..];
            if choose_branch && disp(&group[0]) == "or" && !branches.is_empty() {
                return key_leaves(&branches[rand_below(branches.len() as u64) as usize], true);
            }
            branches.iter().flat_map(|branch| key_leaves(branch, choose_branch)).collect()
        }
        _ => vec![expr.clone()],
    }
}

fn key_requirement_met(expr: &V, x: &V, unqualified: bool) -> bool {
    match expr {
        V::List(group) if !group.is_empty() => {
            let mut branches = group[1..].iter();
            match disp(&group[0]).as_str() {
                "and" => branches.all(|part| key_requirement_met(part, x, unqualified)),
                "or" => branches.any(|part| key_requirement_met(part, x, unqualified)),
                _ => false,
            }
        }
        _ => get_in(x, &key_name(expr, unqualified)).is_some(),
    }
}

fn key_value_specs(spec: &V, x: &V) -> Vec<(V, V, V)> {
    let unqualified: Vec<_> = ["req-un", "opt-un"].iter()
        .flat_map(|field| items(&sf(spec, field)))
        .flat_map(|expr| key_leaves(&expr, false))
        .map(|name| (key_name(&name, true), name))
        .collect();
    map_entries(x).unwrap_or_default().into_iter().filter_map(|(key, value)| {
        let name = unqualified.iter().find(|(actual, _)| eq(actual, &key))
            .map_or_else(|| key.clone(), |(_, name)| name.clone());
        if matches!(&name, V::Kw(n) if n.contains('/')) && spec_lookup(&name).is_some() {
            Some((key, name, value))
        } else {
            None
        }
    }).collect()
}

fn transform_keys(spec: &V, x: &V, transform: impl Fn(&V, &V) -> V) -> V {
    let mut out = x.clone();
    for (key, name, value) in key_value_specs(spec, x) {
        out = c_assoc(&[out, key, transform(&name, &value)]);
    }
    out
}

fn coll_shape_ok(spec: &V, x: &V) -> bool {
    if !truthy(&c_coll_Q(&[x.clone()])) {
        return false;
    }
    let kind = sf(spec, "kind");
    if !matches!(kind, V::Nil) && !truthy(&call(&kind, &[x.clone()])) {
        return false;
    }
    let bound = |k: &str| match sf(spec, k) {
        V::Nil => None,
        v => Some(num(&v)),
    };
    let (exact, min, max) = (bound("count"), bound("min-count"), bound("max-count"));
    if exact.is_some() || min.is_some() || max.is_some() {
        let n = items(x).len() as f64;
        if exact.is_some_and(|c| n != c)
            || min.is_some_and(|c| n < c)
            || max.is_some_and(|c| n > c)
        {
            return false;
        }
    }
    if truthy(&sf(spec, "distinct")) {
        let values = items(x);
        return values.len() < 2 || truthy(&c_distinct_Q(&values));
    }
    true
}

fn spec_sample_items(value: &V) -> Vec<V> {
    let limit = to_i64(&spec__STcoll_check_limit_ST(&[])).max(0);
    if is_lazy(value) {
        items(&c_take(&[V::Int(limit), value.clone()]))
    } else {
        items(value).into_iter().take(limit as usize).collect()
    }
}

// ---- regex ops over a sequence. Each result is (conformed, next index); a
// None conformed value means the op matched nothing and adds no key.

fn re_spec(spec: &V, xs: &[V], i: usize) -> Vec<(Option<V>, usize)> {
    let spec = spec_resolve(spec);
    match spec_tag(&spec).as_deref() {
        Some("keys*") => {
            let keys = sf(&spec, "spec");
            let mut pairs = Vec::new();
            let mut out = Vec::new();
            for end in (i..=xs.len()).step_by(2) {
                if end > i {
                    if !matches!(&xs[end - 2], V::Kw(_)) {
                        break;
                    }
                    pairs.extend_from_slice(&xs[end - 2..end]);
                }
                let value = spec_conform_value(&keys, &mapv(pairs.clone()));
                if !is_invalid(&value) {
                    out.push((Some(value), end));
                }
            }
            out.reverse();
            out
        }
        Some("&") => {
            let predicates = items(&sf(&spec, "predicates"));
            re_spec(&sf(&spec, "regex"), xs, i)
                .into_iter()
                .filter_map(|(value, end)| {
                    let mut conformed = value.unwrap_or_else(|| vecv(Vec::new()));
                    for pred in &predicates {
                        conformed = spec_conform_value(pred, &conformed);
                        if is_invalid(&conformed) {
                            return None;
                        }
                    }
                    Some((Some(conformed), end))
                })
                .collect()
        }
        Some("cat") => {
            let parts = items(&sf(&spec, "specs"));
            let mut states: Vec<(Vec<V>, usize)> = vec![(Vec::new(), i)];
            for pair in parts.chunks(2) {
                let mut next = Vec::new();
                for (acc, at) in &states {
                    for (v, n) in re_spec(&pair[1], xs, *at) {
                        let mut acc2 = acc.clone();
                        if let Some(v) = v {
                            acc2.push(pair[0].clone());
                            acc2.push(v);
                        }
                        next.push((acc2, n));
                    }
                }
                states = next;
                if states.is_empty() {
                    break;
                }
            }
            states.into_iter().map(|(acc, n)| (Some(mapv(acc)), n)).collect()
        }
        Some("alt") => {
            let mut out = Vec::new();
            for pair in items(&sf(&spec, "specs")).chunks(2) {
                for (v, n) in re_spec(&pair[1], xs, i) {
                    out.push((Some(vecv(vec![pair[0].clone(), v.unwrap_or(V::Nil)])), n));
                }
            }
            out
        }
        Some(op @ ("*" | "+")) => {
            // Greedy: longer matches first.
            let inner = sf(&spec, "spec");
            let mut out = Vec::new();
            re_repeat(&inner, xs, i, Vec::new(), &mut out);
            out.reverse();
            out.into_iter()
                .filter(|(acc, _)| op == "*" || !acc.is_empty())
                .map(|(acc, n)| (if acc.is_empty() { None } else { Some(vecv(acc)) }, n))
                .collect()
        }
        Some("?") => {
            let mut out: Vec<(Option<V>, usize)> = re_spec(&sf(&spec, "spec"), xs, i);
            out.push((None, i));
            out
        }
        _ => match xs.get(i) {
            Some(x) => {
                let r = spec_conform_value(&spec, x);
                if is_invalid(&r) { Vec::new() } else { vec![(Some(r), i + 1)] }
            }
            None => Vec::new(),
        },
    }
}

fn re_repeat(inner: &V, xs: &[V], i: usize, acc: Vec<V>, out: &mut Vec<(Vec<V>, usize)>) {
    out.push((acc.clone(), i));
    for (v, n) in re_spec(inner, xs, i) {
        if n > i {
            let mut acc2 = acc.clone();
            acc2.push(v.unwrap_or(V::Nil));
            re_repeat(inner, xs, n, acc2, out);
        }
    }
}

// ---- explain

fn problem(path: &[V], pred: V, val: &V, via: &[V], inn: &[V], reason: Option<&str>) -> V {
    let mut xs = vec![
        kw("path"),
        vecv(path.to_vec()),
        kw("pred"),
        pred,
        kw("val"),
        val.clone(),
        kw("via"),
        vecv(via.to_vec()),
        kw("in"),
        vecv(inn.to_vec()),
    ];
    if let Some(r) = reason {
        xs.push(kw("reason"));
        xs.push(s(r));
    }
    mapv(xs)
}

fn with(xs: &[V], x: V) -> Vec<V> {
    let mut out = xs.to_vec();
    out.push(x);
    out
}

fn explain_problems(spec: &V, x: &V, path: &[V], via: &[V], inn: &[V]) -> Vec<V> {
    let via = match spec {
        V::Kw(_) => with(via, spec.clone()),
        _ => via.to_vec(),
    };
    let spec = spec_resolve(spec);
    if !is_invalid(&spec_conform_value(&spec, x)) {
        return Vec::new();
    }
    if is_regex_op(&spec) {
        if !matches!(x, V::Vector(_) | V::List(_) | V::Lazy(_) | V::Nil) {
            return vec![problem(path, sym("clojure.core/sequential?"), x, &via, inn, None)];
        }
        let xs = items(x);
        let best = re_spec(&spec, &xs, 0).into_iter().map(|(_, n)| n).max();
        return match best {
            Some(n) if n < xs.len() => {
                vec![problem(path, form_of(&spec), &xs[n], &via, &with(inn, V::Int(n as i64)), Some("Extra input"))]
            }
            _ => re_explain(&spec, &xs, 0, path, &via, inn),
        };
    }
    match spec_tag(&spec).as_deref() {
        Some("and") => {
            let mut cur = x.clone();
            for p in items(&sf(&spec, "specs")) {
                let r = spec_conform_value(&p, &cur);
                if is_invalid(&r) {
                    return explain_problems(&p, &cur, path, &via, inn);
                }
                cur = r;
            }
            Vec::new()
        }
        Some("or") => items(&sf(&spec, "specs"))
            .chunks(2)
            .flat_map(|pair| explain_problems(&pair[1], x, &with(path, pair[0].clone()), &via, inn))
            .collect(),
        Some("nilable") => {
            let mut ps = explain_problems(&sf(&spec, "spec"), x, &with(path, skw("pred")), &via, inn);
            ps.push(problem(&with(path, skw("nil")), sym("nil?"), x, &via, inn, None));
            ps
        }
        Some("spec") | Some("with-gen") => explain_problems(&sf(&spec, "spec"), x, path, &via, inn),
        Some("multi-spec") => {
            let (key, pred) = multi_spec_pred(&spec, x);
            let path = with(path, key);
            match pred {
                Some(pred) => explain_problems(&pred, x, &path, &via, inn),
                None => vec![problem(&path, sf(&spec, "form"), x, &via, inn, Some("no method"))],
            }
        }
        Some("coll-of" | "every") => {
            if !coll_shape_ok(&spec, x) {
                return vec![problem(path, form_of(&spec), x, &via, inn, None)];
            }
            let mut out = Vec::new();
            let sampled = spec_tag(&spec).as_deref() == Some("every");
            let values = if sampled { spec_sample_items(x) } else { items(x) };
            let error_limit = to_i64(&spec__STcoll_error_limit_ST(&[])).max(0) as usize;
            for (i, item) in values.iter().enumerate() {
                out.extend(explain_problems(&sf(&spec, "spec"), item, path, &via, &with(inn, V::Int(i as i64))));
                if sampled && out.len() >= error_limit {
                    out.truncate(error_limit);
                    break;
                }
            }
            out
        }
        Some("map-of" | "every-kv") => match map_entries(x) {
            None => vec![problem(path, sym("clojure.core/map?"), x, &via, inn, None)],
            Some(entries) => {
                if !coll_shape_ok(&spec, x) {
                    return vec![problem(path, form_of(&spec), x, &via, inn, None)];
                }
                let mut out = Vec::new();
                let error_limit = to_i64(&spec__STcoll_error_limit_ST(&[])).max(0) as usize;
                for (k, v) in entries {
                    out.extend(explain_problems(&sf(&spec, "kspec"), &k, path, &via, &with(&with(inn, k.clone()), V::Int(0))));
                    out.extend(explain_problems(&sf(&spec, "vspec"), &v, path, &via, &with(&with(inn, k.clone()), V::Int(1))));
                    if spec_tag(&spec).as_deref() == Some("every-kv") && out.len() >= error_limit {
                        out.truncate(error_limit);
                        break;
                    }
                }
                out
            }
        },
        Some("tuple") => {
            let specs = items(&sf(&spec, "specs"));
            let xs = items(x);
            if !matches!(x, V::Vector(_)) || xs.len() != specs.len() {
                let pred = sym(&format!("(clojure.core/= (clojure.core/count %) {})", specs.len()));
                return vec![problem(path, pred, x, &via, inn, None)];
            }
            let mut out = Vec::new();
            for (i, (p, item)) in specs.iter().zip(xs.iter()).enumerate() {
                let i = V::Int(i as i64);
                out.extend(explain_problems(p, item, &with(path, i.clone()), &via, &with(inn, i)));
            }
            out
        }
        Some("keys") => keys_problems(&spec, x, path, &via, inn),
        Some("merge") => items(&sf(&spec, "specs")).iter().flat_map(|p| explain_problems(p, x, path, &via, inn)).collect(),
        _ => vec![problem(path, pred_form(&spec), x, &via, inn, None)],
    }
}

fn re_explain(spec: &V, xs: &[V], i: usize, path: &[V], via: &[V], inn: &[V]) -> Vec<V> {
    let spec = spec_resolve(spec);
    match spec_tag(&spec).as_deref() {
        Some("keys*") => {
            let pairs = &xs[i..];
            if pairs.len() % 2 == 0 && pairs.iter().step_by(2).all(|k| matches!(k, V::Kw(_))) {
                explain_problems(&sf(&spec, "spec"), &mapv(pairs.to_vec()), path, via, inn)
            } else {
                vec![problem(path, form_of(&spec), &listv(pairs.to_vec()), via, inn, None)]
            }
        }
        Some("&") => {
            let inner = sf(&spec, "regex");
            let Some((matched, _)) = re_spec(&inner, xs, i).into_iter().max_by_key(|(_, end)| *end) else {
                return re_explain(&inner, xs, i, path, via, inn);
            };
            let mut value = matched.unwrap_or_else(|| vecv(Vec::new()));
            for pred in items(&sf(&spec, "predicates")) {
                let problems = explain_problems(&pred, &value, path, via, inn);
                if !problems.is_empty() {
                    return problems;
                }
                value = spec_conform_value(&pred, &value);
            }
            Vec::new()
        }
        Some("cat") => {
            let mut at = i;
            for pair in items(&sf(&spec, "specs")).chunks(2) {
                let path2 = with(path, pair[0].clone());
                match re_spec(&pair[1], xs, at).into_iter().map(|(_, n)| n).max() {
                    Some(n) => at = n,
                    None => {
                        if at >= xs.len() {
                            return vec![problem(&path2, pred_form(&spec_resolve(&pair[1])), &listv(Vec::new()), via, inn, Some("Insufficient input"))];
                        }
                        return re_explain(&pair[1], xs, at, &path2, via, inn);
                    }
                }
            }
            Vec::new()
        }
        Some("alt") => items(&sf(&spec, "specs"))
            .chunks(2)
            .flat_map(|pair| re_explain(&pair[1], xs, i, &with(path, pair[0].clone()), via, inn))
            .collect(),
        Some("*") | Some("+") | Some("?") => re_explain(&sf(&spec, "spec"), xs, i, path, via, inn),
        _ => match xs.get(i) {
            Some(x) => explain_problems(&spec, x, path, via, &with(inn, V::Int(i as i64))),
            None => vec![problem(path, pred_form(&spec), &listv(Vec::new()), via, inn, Some("Insufficient input"))],
        },
    }
}

fn keys_problems(spec: &V, x: &V, path: &[V], via: &[V], inn: &[V]) -> Vec<V> {
    let Some(_) = map_entries(x) else {
        return vec![problem(path, sym("clojure.core/map?"), x, via, inn, None)];
    };
    let mut out = Vec::new();
    for (field, unqualified) in [("req", false), ("req-un", true)] {
        for k in items(&sf(spec, field)) {
            if !key_requirement_met(&k, x, unqualified) {
                let pred = if matches!(k, V::List(_)) {
                    k
                } else {
                    let key = key_name(&k, unqualified);
                    sym(&format!("(clojure.core/fn [%] (clojure.core/contains? % {}))", pr(&key, true)))
                };
                out.push(problem(path, pred, x, via, inn, None));
            }
        }
    }
    for (key, name, value) in key_value_specs(spec, x) {
        out.extend(explain_problems(&name, &value, &with(path, key.clone()), via, &with(inn, key)));
    }
    out
}

pub fn spec_explain_data(a: &[V]) -> V {
    let problems = explain_problems(&a[0], &a[1], &[], &[], &[]);
    if problems.is_empty() {
        return V::Nil;
    }
    mapv(vec![skw("problems"), vecv(problems), skw("spec"), a[0].clone(), skw("value"), a[1].clone()])
}

fn explain_text(data: &V) -> String {
    if matches!(data, V::Nil) {
        return "Success!\n".to_string();
    }
    let mut out = String::new();
    for p in items(&c_get(&[data.clone(), skw("problems")])) {
        let g = |k: &str| c_get(&[p.clone(), kw(k)]);
        let mut line = format!("{} - failed: ", pr(&g("val"), true));
        line.push_str(&match g("reason") {
            V::Nil => pr(&g("pred"), true),
            r => disp(&r),
        });
        if let V::Vector(inn) = g("in") {
            if !inn.is_empty() {
                line.push_str(&format!(" in: {}", pr(&g("in"), true)));
            }
        }
        if let V::Vector(at) = g("path") {
            if !at.is_empty() {
                line.push_str(&format!(" at: {}", pr(&g("path"), true)));
            }
        }
        if let V::Vector(via) = g("via") {
            if let Some(last) = via.last() {
                line.push_str(&format!(" spec: {}", pr(last, true)));
            }
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

pub fn spec_explain_str(a: &[V]) -> V {
    s(&explain_text(&spec_explain_data(a)))
}

pub fn spec_explain(a: &[V]) -> V {
    print!("{}", explain_text(&spec_explain_data(a)));
    V::Nil
}

pub fn spec_explain_printer(a: &[V]) -> V {
    print!("{}", explain_text(&a[0]));
    V::Nil
}

pub fn spec_explain_out(a: &[V]) -> V {
    spec_explain_printer(a)
}

pub fn spec_check_asserts(a: &[V]) -> V {
    SPEC_CHECK_ASSERTS.store(truthy(&a[0]), std::sync::atomic::Ordering::Relaxed);
    spec_check_asserts_Q(&[])
}

pub fn spec_check_asserts_Q(_a: &[V]) -> V {
    V::Bool(SPEC_CHECK_ASSERTS.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn spec_assert_ST(a: &[V]) -> V {
    if truthy(&spec_valid_Q(a)) {
        return a[1].clone();
    }
    let data = spec_explain_data(a);
    let msg = format!("Spec assertion failed\n{}", explain_text(&data));
    throw_val(c_ex_info(&[s(&msg), c_assoc(&[data, skw("failure"), kw("assertion-failed")])]))
}

// ---- constructors

pub fn spec_def(a: &[V]) -> V {
    SPECS.with(|r| {
        let mut r = r.borrow_mut();
        match r.iter().position(|(k, _)| eq(k, &a[0])) {
            Some(i) if matches!(a[1], V::Nil) => { r.remove(i); }
            Some(i) => r[i].1 = a[1].clone(),
            None if matches!(a[1], V::Nil) => {}
            None => r.push((a[0].clone(), a[1].clone())),
        }
    });
    a[0].clone()
}

pub fn spec_registry(_a: &[V]) -> V {
    SPECS.with(|r| mapv(r.borrow().iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect()))
}

pub fn spec_get_spec(a: &[V]) -> V {
    spec_lookup(&a[0]).unwrap_or(V::Nil)
}

pub fn spec_spec(a: &[V]) -> V {
    spec_op("spec", vec![kw("spec"), a[0].clone()])
}

pub fn spec_conformer(a: &[V]) -> V {
    spec_op("conformer", vec![
        kw("conform"), a[0].clone(),
        kw("unform"), a.get(1).cloned().unwrap_or(V::Nil),
    ])
}

fn spec_conformer_fn(value: &V) -> V {
    if spec_tag(value).as_deref() == Some("pred") {
        sf(value, "fn")
    } else {
        value.clone()
    }
}

pub fn spec_and(a: &[V]) -> V {
    spec_op("and", vec![kw("specs"), vecv(a.to_vec())])
}

pub fn spec_or(a: &[V]) -> V {
    spec_op("or", vec![kw("specs"), vecv(a.to_vec())])
}

pub fn spec_nilable(a: &[V]) -> V {
    spec_op("nilable", vec![kw("spec"), a[0].clone()])
}

fn coll_spec(op: &str, a: &[V]) -> V {
    let mut xs = vec![kw("spec"), a[0].clone()];
    xs.extend(a[1..].iter().cloned());
    spec_op(op, xs)
}

pub fn spec_coll_of(a: &[V]) -> V {
    coll_spec("coll-of", a)
}

pub fn spec_every(a: &[V]) -> V {
    coll_spec("every", a)
}

fn map_spec(op: &str, a: &[V]) -> V {
    let mut xs = vec![kw("kspec"), a[0].clone(), kw("vspec"), a[1].clone()];
    xs.extend(a[2..].iter().cloned());
    spec_op(op, xs)
}

pub fn spec_map_of(a: &[V]) -> V {
    map_spec("map-of", a)
}

pub fn spec_every_kv(a: &[V]) -> V {
    map_spec("every-kv", a)
}

pub fn spec_tuple(a: &[V]) -> V {
    spec_op("tuple", vec![kw("specs"), vecv(a.to_vec())])
}

pub fn spec_keys(a: &[V]) -> V {
    let opts = mapv(a.to_vec());
    let get = |k: &str| vecv(items(&c_get(&[opts.clone(), kw(k)])));
    spec_op(
        "keys",
        vec![kw("req"), get("req"), kw("opt"), get("opt"), kw("req-un"), get("req-un"), kw("opt-un"), get("opt-un")],
    )
}

pub fn spec_keys_ST(a: &[V]) -> V {
    spec_op("keys*", vec![kw("spec"), spec_keys(a)])
}

pub fn spec_merge(a: &[V]) -> V {
    spec_op("merge", vec![kw("specs"), vecv(a.to_vec())])
}

pub fn spec_int_in(a: &[V]) -> V {
    spec_op("int-in", vec![kw("min"), a[0].clone(), kw("max"), a[1].clone()])
}

pub fn spec_int_in_range_Q(a: &[V]) -> V {
    V::Bool(matches!(a, [V::Int(start), V::Int(end), V::Int(value)] if start <= value && value < end))
}

fn spec_instant_millis(value: &V) -> Option<i64> {
    match value {
        V::Obj(o) if matches!(&*o.class, "Date" | "Instant") => {
            Some(to_i64(&obj_field(o, "ms")))
        }
        _ => None,
    }
}

pub fn spec_inst_in_range_Q(a: &[V]) -> V {
    let bounds = (spec_instant_millis(&a[0]), spec_instant_millis(&a[1]), spec_instant_millis(&a[2]));
    V::Bool(matches!(bounds, (Some(start), Some(end), Some(value)) if start <= value && value < end))
}

pub fn spec_inst_in(a: &[V]) -> V {
    spec_op("inst-in", vec![kw("min"), a[0].clone(), kw("max"), a[1].clone()])
}

pub fn spec_double_in(a: &[V]) -> V {
    spec_op("double-in", a.to_vec())
}

pub fn spec_cat(a: &[V]) -> V {
    spec_op("cat", vec![kw("specs"), vecv(a.to_vec())])
}

pub fn spec_alt(a: &[V]) -> V {
    spec_op("alt", vec![kw("specs"), vecv(a.to_vec())])
}

pub fn spec__ST(a: &[V]) -> V {
    spec_op("*", vec![kw("spec"), a[0].clone()])
}

pub fn spec__PL(a: &[V]) -> V {
    spec_op("+", vec![kw("spec"), a[0].clone()])
}

pub fn spec__Q(a: &[V]) -> V {
    spec_op("?", vec![kw("spec"), a[0].clone()])
}

pub fn spec__AMP(a: &[V]) -> V {
    spec_op("&", vec![
        kw("regex"), a[0].clone(),
        kw("predicates"), vecv(a[1..].to_vec()),
    ])
}

// (s/with-gen spec gen-fn)
pub fn spec_with_gen(a: &[V]) -> V {
    spec_op("with-gen", vec![kw("spec"), a[0].clone(), kw("gen"), a[1].clone()])
}

pub fn spec_fspec(a: &[V]) -> V {
    spec_op("fspec", a.to_vec())
}

pub fn c_rt_spec_multi_spec(a: &[V]) -> V {
    multi_dispatch(&a[1]);
    spec_op("multi-spec", vec![kw("form"), a[0].clone(), kw("multi"), a[1].clone(),
        kw("retag"), a[2].clone(), kw("retag-form"), a[3].clone()])
}

// (rt-spec-fdef 'f f :args spec :ret spec :fn spec)
pub fn c_rt_spec_fdef(a: &[V]) -> V {
    let mut xs = vec![kw("var"), a[1].clone(), kw("name"), a[0].clone()];
    xs.extend(a[2..].iter().cloned());
    let fspec = spec_op("fspec", xs);
    spec_def(&[a[0].clone(), fspec]);
    a[0].clone()
}

pub fn spec_valid_Q(a: &[V]) -> V {
    V::Bool(!is_invalid(&spec_conform_value(&a[0], &a[1])))
}

pub fn spec_conform(a: &[V]) -> V {
    spec_conform_value(&a[0], &a[1])
}

pub fn spec_unform(a: &[V]) -> V {
    let spec = spec_resolve(&a[0]);
    if is_regex_op(&spec) {
        return listv(unform_regex(&spec, &a[1]));
    }
    match (spec_tag(&spec).as_deref(), &a[1]) {
        (Some("conformer"), value) => {
            let f = spec_conformer_fn(&sf(&spec, "unform"));
            if matches!(f, V::Nil) {
                fail("No unform function for conformer");
            }
            call(&f, &[value.clone()])
        }
        (Some("spec") | Some("with-gen"), value) => spec_unform(&[sf(&spec, "spec"), value.clone()]),
        (Some("multi-spec"), value) => match multi_spec_pred(&spec, value).1 {
            Some(pred) => spec_unform(&[pred, value.clone()]),
            None => fail("No multimethod implementation for spec value"),
        },
        (Some("keys"), value) => transform_keys(&spec, value, |name, value| spec_unform(&[name.clone(), value.clone()])),
        (Some("nilable"), value) if !matches!(value, V::Nil) => {
            spec_unform(&[sf(&spec, "spec"), value.clone()])
        }
        (Some("and"), value) => items(&sf(&spec, "specs")).into_iter().rev()
            .fold(value.clone(), |v, p| spec_unform(&[p, v])),
        (Some("or"), V::Vector(kv)) if kv.len() == 2 => items(&sf(&spec, "specs"))
            .chunks_exact(2)
            .find(|pair| eq(&pair[0], &kv[0]))
            .map_or_else(|| kv[1].clone(), |pair| spec_unform(&[pair[1].clone(), kv[1].clone()])),
        _ => a[1].clone(),
    }
}

fn unform_regex(spec: &V, value: &V) -> Vec<V> {
    let spec = spec_resolve(spec);
    match spec_tag(&spec).as_deref() {
        Some("cat") => items(&sf(&spec, "specs")).chunks_exact(2)
            .filter_map(|pair| get_in(value, &pair[0]).map(|v| unform_regex(&pair[1], &v)))
            .flatten()
            .collect(),
        Some("alt") => {
            let tagged = items(value);
            items(&sf(&spec, "specs")).chunks_exact(2)
                .find(|pair| eq(&pair[0], &tagged[0]))
                .map_or_else(Vec::new, |pair| unform_regex(&pair[1], &tagged[1]))
        }
        Some("*" | "+") => items(value).iter()
            .flat_map(|item| unform_regex(&sf(&spec, "spec"), item))
            .collect(),
        Some("?") if matches!(value, V::Vector(v) if v.is_empty()) => Vec::new(),
        Some("?") => unform_regex(&sf(&spec, "spec"), value),
        Some("keys*") => map_entries(&spec_unform(&[sf(&spec, "spec"), value.clone()]))
            .unwrap_or_default().into_iter()
            .flat_map(|(k, v)| [k, v])
            .collect(),
        Some("&") => {
            let value = items(&sf(&spec, "predicates")).into_iter().rev()
                .fold(value.clone(), |v, pred| spec_unform(&[pred, v]));
            unform_regex(&sf(&spec, "regex"), &value)
        }
        _ => vec![spec_unform(&[spec, value.clone()])],
    }
}

pub fn spec_invalid_Q(a: &[V]) -> V {
    V::Bool(is_invalid(&a[0]))
}

pub fn spec_spec_Q(a: &[V]) -> V {
    if spec_tag(&a[0]).is_some() && !is_regex_op(&a[0]) {
        a[0].clone()
    } else {
        V::Nil
    }
}

pub fn spec_regex_Q(a: &[V]) -> V {
    if is_regex_op(&a[0]) { a[0].clone() } else { V::Nil }
}

// The source form of a spec, as s/form returns it.
fn form_of(spec: &V) -> V {
    let q = |n: &str| sym(&format!("{}/{}", SPEC_NS, n));
    let forms = |k: &str| items(&sf(spec, k)).iter().map(|p| match p {
        V::Kw(_) => p.clone(),
        _ => pred_form(p),
    }).collect::<Vec<_>>();
    let tagged = |k: &str| items(&sf(spec, k)).chunks(2).flat_map(|c| [c[0].clone(), pred_form(&c[1])]).collect::<Vec<_>>();
    let one = |k: &str| pred_form(&sf(spec, k));
    let out = |head: &str, rest: Vec<V>| {
        let mut xs = vec![q(head)];
        xs.extend(rest);
        listv(xs)
    };
    match spec_tag(spec).as_deref() {
        Some("pred") => sf(spec, "form"),
        Some("conformer") => {
            let mut args = vec![one("conform")];
            if !matches!(sf(spec, "unform"), V::Nil) {
                args.push(one("unform"));
            }
            out("conformer", args)
        }
        Some(op @ ("and" | "merge" | "tuple")) => out(op, forms("specs")),
        Some(op @ ("or" | "cat" | "alt")) => out(op, tagged("specs")),
        Some("&") => {
            let mut args = vec![one("regex")];
            args.extend(forms("predicates"));
            out("&", args)
        }
        Some(op @ ("nilable" | "*" | "+" | "?" | "spec")) => out(op, vec![one("spec")]),
        Some(op @ ("coll-of" | "every")) => out(op, vec![one("spec")]),
        Some(op @ ("map-of" | "every-kv")) => out(op, vec![one("kspec"), one("vspec")]),
        Some(op @ ("int-in" | "inst-in")) => out(op, vec![sf(spec, "min"), sf(spec, "max")]),
        Some("double-in") => out("double-in", ["min", "max", "infinite?", "NaN?"]
            .into_iter()
            .filter_map(|key| get_in(spec, &kw(key)).map(|value| [kw(key), value]))
            .flatten()
            .collect()),
        Some("keys*") => {
            let args = items(&form_of(&sf(spec, "spec")));
            out("keys*", args.into_iter().skip(1).collect())
        }
        Some("keys") => {
            let mut rest = Vec::new();
            for k in ["req", "opt", "req-un", "opt-un"] {
                let ks = items(&sf(spec, k));
                if !ks.is_empty() {
                    rest.push(kw(k));
                    rest.push(vecv(ks));
                }
            }
            out("keys", rest)
        }
        Some("fspec") => {
            let mut rest = Vec::new();
            for k in ["args", "ret", "fn"] {
                if !matches!(sf(spec, k), V::Nil) {
                    rest.push(kw(k));
                    rest.push(one(k));
                }
            }
            out("fspec", rest)
        }
        Some("multi-spec") => out("multi-spec", vec![sf(spec, "form"), sf(spec, "retag-form")]),
        Some("with-gen") => one("spec"),
        _ => match spec {
            V::Kw(_) => spec.clone(),
            other => pred_form(other),
        },
    }
}

pub fn spec_form(a: &[V]) -> V {
    match &a[0] {
        V::Kw(_) | V::Sym(_) => form_of(&spec_resolve(&a[0])),
        other => form_of(other),
    }
}

pub fn spec_describe(a: &[V]) -> V {
    // Like s/abbrev: names without their namespaces.
    fn abbrev(v: &V) -> V {
        match v {
            V::Sym(x) => sym(x.rsplit('/').next().unwrap_or(x)),
            V::List(xs) => listv(xs.iter().map(abbrev).collect()),
            V::Vector(xs) => vecv(xs.iter().map(abbrev).collect()),
            other => other.clone(),
        }
    }
    abbrev(&spec_form(a))
}

// ---- generators (clojure.spec.gen.alpha)
// A generator is a map {:clojure.spec.alpha/op :gen, :f (fn [] value)}.

fn gen_of(f: impl Fn() -> V + Send + Sync + 'static) -> V {
    spec_op("gen", vec![kw("f"), fnv(move |_| f())])
}

fn gen_run(g: &V) -> V {
    match spec_tag(g).as_deref() {
        Some("gen") => call(&sf(g, "f"), &[]),
        _ => fail("not a generator"),
    }
}

fn rand_below(n: u64) -> u64 {
    if n == 0 { 0 } else { next_random() % n }
}

fn rand_int(lo: i64, hi: i64) -> i64 {
    if hi <= lo {
        return lo;
    }
    let size = (i128::from(hi) - i128::from(lo) + 1) as u64;
    let offset = if size == 0 { next_random() } else { rand_below(size) };
    (i128::from(lo) + i128::from(offset)) as i64
}

fn rand_string() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    (0..rand_below(8)).map(|_| CHARS[rand_below(CHARS.len() as u64) as usize] as char).collect()
}

// A value for a named predicate, or None when there is no generator for it.
fn gen_for_pred(name: &str) -> Option<V> {
    let base = name.rsplit('/').next().unwrap_or(name);
    Some(match base {
        "int?" | "integer?" | "number?" => V::Int(rand_int(-1000, 1000)),
        "pos-int?" | "pos?" => V::Int(rand_int(1, 1000)),
        "nat-int?" => V::Int(rand_int(0, 1000)),
        "neg-int?" | "neg?" => V::Int(rand_int(-1000, -1)),
        "zero?" => V::Int(0),
        "even?" => V::Int(rand_int(-500, 500) * 2),
        "odd?" => V::Int(rand_int(-500, 500) * 2 + 1),
        "double?" | "float?" => V::Float((next_random() >> 11) as f64 / (1u64 << 53) as f64 * 2000.0 - 1000.0),
        "string?" => s(&rand_string()),
        "keyword?" | "simple-keyword?" => kw(&format!("k{}", rand_string())),
        "symbol?" | "simple-symbol?" => sym(&format!("s{}", rand_string())),
        "boolean?" => V::Bool(rand_below(2) == 1),
        "true?" => V::Bool(true),
        "false?" => V::Bool(false),
        "nil?" => V::Nil,
        "char?" => V::Char((b'a' + rand_below(26) as u8) as char),
        "any?" | "some?" => match rand_below(4) {
            0 => V::Int(rand_int(-100, 100)),
            1 => s(&rand_string()),
            2 => kw(&format!("k{}", rand_string())),
            _ => V::Bool(true),
        },
        "map?" => mapv(Vec::new()),
        "vector?" | "coll?" | "sequential?" | "seqable?" => vecv((0..rand_below(5)).map(|_| V::Int(rand_int(-100, 100))).collect()),
        "set?" => setv((0..rand_below(5)).map(|_| V::Int(rand_int(-100, 100))).collect()),
        "list?" | "seq?" => listv((0..rand_below(5)).map(|_| V::Int(rand_int(-100, 100))).collect()),
        _ => return None,
    })
}

fn gen_count(spec: &V) -> usize {
    let bound = |k: &str| match sf(spec, k) {
        V::Nil => None,
        v => Some(to_i64(&v).max(0) as usize),
    };
    if let Some(c) = bound("count") {
        return c;
    }
    let lo = bound("min-count").unwrap_or(0);
    let hi = bound("max-count").unwrap_or(lo + 8).max(lo);
    rand_int(lo as i64, hi as i64) as usize
}

fn gen_value(spec: &V, depth: usize) -> V {
    if depth > 30 {
        fail("Unable to construct gen: spec is too deeply recursive");
    }
    let spec = spec_resolve(spec);
    if let generator @ V::Fn(_) = sf(&spec, "gen") {
        return gen_run(&call(&generator, &[]));
    }
    if let V::Set(xs) = &spec {
        let all: Vec<V> = xs.iter().cloned().collect();
        return all.get(rand_below(all.len() as u64) as usize).cloned().unwrap_or(V::Nil);
    }
    if is_regex_op(&spec) {
        return listv(gen_regex(&spec, depth));
    }
    match spec_tag(&spec).as_deref() {
        Some("pred") => {
            let form = sf(&spec, "form");
            if let V::Set(_) = form {
                return gen_value(&sf(&spec, "fn"), depth);
            }
            match gen_for_pred(&disp(&form)) {
                Some(v) => v,
                None => fail(&format!("Unable to construct gen at: [] for: {}", pr(&form, true))),
            }
        }
        Some("fspec") => {
            let args = sf(&spec, "args");
            let ret = sf(&spec, "ret");
            fnv(move |values| {
                let actual = listv(values.to_vec());
                if is_invalid(&spec_conform_value(&args, &actual)) {
                    return spec_assert_ST(&[args.clone(), actual]);
                }
                if matches!(ret, V::Nil) { V::Nil } else { gen_value(&ret, 0) }
            })
        }
        Some("multi-spec") => {
            let multi = multi_dispatch(&sf(&spec, "multi"));
            let methods: Vec<_> = multi.methods().into_iter().filter(|(k, _)| !is_invalid(k)).collect();
            let Some((key, method)) = methods.get(rand_below(methods.len() as u64) as usize) else {
                fail("Unable to construct gen for a multimethod with no spec methods");
            };
            let pred = call(method, &[V::Nil]);
            let value = gen_value(&pred, depth + 1);
            let retag = sf(&spec, "retag");
            if matches!(retag, V::Kw(_)) {
                c_assoc(&[value, retag, key.clone()])
            } else {
                call(&retag, &[value, key.clone()])
            }
        }
        Some("and") => {
            let parts = items(&sf(&spec, "specs"));
            for _ in 0..100 {
                let v = gen_value(&parts[0], depth + 1);
                if !is_invalid(&spec_conform_value(&spec, &v)) {
                    return v;
                }
            }
            fail(&format!("Couldn't satisfy such-that predicate after 100 tries: {}", pr(&form_of(&spec), true)))
        }
        Some("or") => {
            let parts = items(&sf(&spec, "specs"));
            let n = parts.len() / 2;
            gen_value(&parts[2 * rand_below(n as u64) as usize + 1], depth + 1)
        }
        Some("nilable") => {
            if rand_below(10) == 0 { V::Nil } else { gen_value(&sf(&spec, "spec"), depth + 1) }
        }
        Some("spec") => gen_value(&sf(&spec, "spec"), depth + 1),
        Some("coll-of" | "every") => {
            let n = gen_count(&spec);
            let kind = sf(&spec, "kind");
            let into = sf(&spec, "into");
            let distinct = truthy(&sf(&spec, "distinct"));
            let mut xs: Vec<V> = Vec::new();
            let mut tries = 0;
            while xs.len() < n && tries < n * 20 + 20 {
                tries += 1;
                let v = gen_value(&sf(&spec, "spec"), depth + 1);
                if !distinct || !xs.iter().any(|x| eq(x, &v)) {
                    xs.push(v);
                }
            }
            let probe = |f: &V| truthy(&call(f, &[setv(Vec::new())]));
            if matches!(into, V::Set(_)) || (!matches!(kind, V::Nil) && probe(&kind)) {
                setv(xs)
            } else if matches!(into, V::List(_)) {
                listv(xs)
            } else {
                vecv(xs)
            }
        }
        Some("map-of" | "every-kv") => {
            let n = gen_count(&spec);
            let mut kvs = Vec::new();
            for _ in 0..n {
                kvs.push(gen_value(&sf(&spec, "kspec"), depth + 1));
                kvs.push(gen_value(&sf(&spec, "vspec"), depth + 1));
            }
            mapv(kvs)
        }
        Some("tuple") => vecv(items(&sf(&spec, "specs")).iter().map(|p| gen_value(p, depth + 1)).collect()),
        Some("keys") => {
            let mut kvs = Vec::new();
            for (field, unq, always) in [("req", false, true), ("req-un", true, true), ("opt", false, false), ("opt-un", true, false)] {
                for k in items(&sf(&spec, field)).iter().flat_map(|expr| key_leaves(expr, true)) {
                    if always || rand_below(2) == 0 {
                        let key = key_name(&k, unq);
                        kvs.push(key);
                        kvs.push(gen_value(&k, depth + 1));
                    }
                }
            }
            mapv(kvs)
        }
        Some("merge") => items(&sf(&spec, "specs"))
            .iter()
            .fold(mapv(Vec::new()), |m, p| c_merge(&[m, gen_value(p, depth + 1)])),
        Some("int-in") => {
            let lo = to_i64(&sf(&spec, "min"));
            let hi = to_i64(&sf(&spec, "max"));
            if lo >= hi {
                fail("Unable to generate an integer from an empty range");
            }
            V::Int(rand_int(lo, hi - 1))
        }
        Some("inst-in") => {
            let min = spec_instant_millis(&sf(&spec, "min"));
            let max = spec_instant_millis(&sf(&spec, "max"));
            match (min, max) {
                (Some(min), Some(max)) if min < max => date("Date", rand_int(min, max - 1)),
                _ => fail("Unable to generate an instant from an empty or invalid range"),
            }
        }
        Some("double-in") => {
            let min = sf(&spec, "min");
            let max = sf(&spec, "max");
            let min = if matches!(min, V::Nil) { None } else { Some(num(&min)) };
            let max = if matches!(max, V::Nil) { None } else { Some(num(&max)) };
            let hi = max.unwrap_or_else(|| 1e9_f64.max(min.unwrap_or(0.0)));
            let lo = min.unwrap_or_else(|| (-1e9_f64).min(hi));
            if lo > hi {
                fail("Unable to generate a double from an empty range");
            }
            if lo == hi {
                return V::Float(lo);
            }
            let fraction = (next_random() >> 11) as f64 / (1u64 << 53) as f64;
            V::Float((1.0 - fraction) * lo + fraction * hi)
        }
        _ => match &spec {
            V::Fn(_) => fail("Unable to construct gen for a predicate function without a name"),
            other => fail(&format!("Unable to construct gen for: {}", pr(other, true))),
        },
    }
}

fn gen_regex(spec: &V, depth: usize) -> Vec<V> {
    let spec = spec_resolve(spec);
    match spec_tag(&spec).as_deref() {
        Some("keys*") => map_entries(&gen_value(&sf(&spec, "spec"), depth + 1))
            .unwrap_or_default().into_iter().flat_map(|(k, v)| [k, v]).collect(),
        Some("&") => {
            let inner = sf(&spec, "regex");
            for _ in 0..100 {
                let values = gen_regex(&inner, depth + 1);
                if !is_invalid(&spec_conform_value(&spec, &listv(values.clone()))) {
                    return values;
                }
            }
            fail("Couldn't generate a sequence satisfying regex predicates after 100 tries")
        }
        Some("cat") => items(&sf(&spec, "specs")).chunks(2).flat_map(|c| gen_regex(&c[1], depth + 1)).collect(),
        Some("alt") => {
            let parts = items(&sf(&spec, "specs"));
            gen_regex(&parts[2 * rand_below((parts.len() / 2) as u64) as usize + 1], depth + 1)
        }
        Some(op @ ("*" | "+" | "?")) => {
            let n = match op {
                "*" => rand_below(5),
                "+" => 1 + rand_below(4),
                _ => rand_below(2),
            };
            (0..n).flat_map(|_| gen_regex(&sf(&spec, "spec"), depth + 1)).collect()
        }
        _ => vec![gen_value(&spec, depth + 1)],
    }
}

pub fn spec_gen(a: &[V]) -> V {
    let spec = a[0].clone();
    gen_of(move || gen_value(&spec, 0))
}

pub fn spec_exercise(a: &[V]) -> V {
    let n = a.get(1).map_or(10, to_i64);
    listv((0..n).map(|_| {
        let v = gen_value(&a[0], 0);
        vecv(vec![v.clone(), spec_conform_value(&a[0], &v)])
    }).collect())
}

pub fn spec_exercise_fn(a: &[V]) -> V {
    let spec = a.get(2).map_or_else(|| spec_resolve(&a[0]), spec_resolve);
    let f = match &a[0] {
        V::Sym(_) => sf(&spec_resolve(&a[0]), "var"),
        f => f.clone(),
    };
    let args_spec = sf(&spec, "args");
    let n = a.get(1).map_or(10, to_i64);
    listv((0..n).map(|_| {
        let args = gen_value(&args_spec, 0);
        let ret = call(&f, &items(&args));
        vecv(vec![args, ret])
    }).collect())
}

pub fn gen_generate(a: &[V]) -> V {
    gen_run(&a[0])
}

pub fn gen_sample(a: &[V]) -> V {
    let n = a.get(1).map_or(10, to_i64);
    listv((0..n).map(|_| gen_run(&a[0])).collect())
}

pub fn gen_return(a: &[V]) -> V {
    let v = a[0].clone();
    gen_of(move || v.clone())
}

pub fn gen_elements(a: &[V]) -> V {
    let xs = items(&a[0]);
    gen_of(move || xs.get(rand_below(xs.len() as u64) as usize).cloned().unwrap_or(V::Nil))
}

pub fn gen_one_of(a: &[V]) -> V {
    let gs = items(&a[0]);
    gen_of(move || gen_run(&gs[rand_below(gs.len() as u64) as usize]))
}

pub fn gen_fmap(a: &[V]) -> V {
    let (f, g) = (a[0].clone(), a[1].clone());
    gen_of(move || call(&f, &[gen_run(&g)]))
}

pub fn gen_such_that(a: &[V]) -> V {
    let (p, g) = (a[0].clone(), a[1].clone());
    gen_of(move || {
        for _ in 0..100 {
            let v = gen_run(&g);
            if truthy(&call(&p, &[v.clone()])) {
                return v;
            }
        }
        fail("Couldn't satisfy such-that predicate after 100 tries.")
    })
}

pub fn gen_choose(a: &[V]) -> V {
    let (lo, hi) = (to_i64(&a[0]), to_i64(&a[1]));
    gen_of(move || V::Int(rand_int(lo, hi)))
}

pub fn gen_vector(a: &[V]) -> V {
    let g = a[0].clone();
    let (lo, hi) = match a.len() {
        1 => (0, 8),
        2 => (to_i64(&a[1]), to_i64(&a[1])),
        _ => (to_i64(&a[1]), to_i64(&a[2])),
    };
    gen_of(move || vecv((0..rand_int(lo, hi)).map(|_| gen_run(&g)).collect()))
}

pub fn gen_tuple(a: &[V]) -> V {
    let gs = a.to_vec();
    gen_of(move || vecv(gs.iter().map(gen_run).collect()))
}

fn pred_gen(name: &'static str) -> V {
    gen_of(move || gen_for_pred(name).unwrap_or(V::Nil))
}

pub fn gen_int(_a: &[V]) -> V {
    pred_gen("int?")
}

pub fn gen_large_integer(_a: &[V]) -> V {
    gen_of(|| V::Int(next_random() as i64))
}

pub fn gen_double(_a: &[V]) -> V {
    pred_gen("double?")
}

pub fn gen_string(_a: &[V]) -> V {
    pred_gen("string?")
}

pub fn gen_string_alphanumeric(_a: &[V]) -> V {
    pred_gen("string?")
}

pub fn gen_keyword(_a: &[V]) -> V {
    pred_gen("keyword?")
}

pub fn gen_boolean(_a: &[V]) -> V {
    pred_gen("boolean?")
}

// ---- clojure.spec.test.alpha

// (stest/check 'f) or (stest/check ['f 'g] {:clojure.spec.test.check/opts {:num-tests n}}):
// calls each fdef'd function with generated :args, checking :ret and :fn.
pub fn stest_check(a: &[V]) -> V {
    let names: Vec<V> = match a.first() {
        None => SPECS.with(|r| {
            r.borrow().iter().filter(|(_, v)| spec_tag(v).as_deref() == Some("fspec")).map(|(k, _)| k.clone()).collect()
        }),
        Some(v @ (V::Vector(_) | V::List(_) | V::Set(_))) => items(v),
        Some(v) => vec![v.clone()],
    };
    let opts = c_get(&[a.get(1).cloned().unwrap_or(V::Nil), kw("clojure.spec.test.check/opts")]);
    let n = match c_get(&[opts, kw("num-tests")]) {
        V::Nil => 100,
        v => to_i64(&v),
    };
    let check_one = |name: &V| -> V {
        let short = |v: &V| disp(v).rsplit('/').next().unwrap_or("").to_string();
        let found = SPECS.with(|r| {
            r.borrow().iter().find(|(k, _)| matches!(k, V::Sym(_)) && short(k) == short(name)).map(|(_, v)| v.clone())
        });
        let Some(fspec) = found else {
            return mapv(vec![kw("sym"), name.clone(), kw("failure"), s("no fdef")]);
        };
        let f = sf(&fspec, "var");
        let (args_spec, ret_spec, fn_spec) = (sf(&fspec, "args"), sf(&fspec, "ret"), sf(&fspec, "fn"));
        let mut result = V::Bool(true);
        let mut fail_args = V::Nil;
        for _ in 0..n {
            let args = gen_value(&args_spec, 0);
            let outcome = catch_clj(|| call(&f, &items(&args)));
            let ok = match outcome {
                Err(e) => {
                    result = e;
                    false
                }
                Ok(ret) => {
                    let ret_ok = matches!(ret_spec, V::Nil) || !is_invalid(&spec_conform_value(&ret_spec, &ret));
                    let fn_ok = matches!(fn_spec, V::Nil) || {
                        let m = mapv(vec![kw("args"), spec_conform_value(&args_spec, &args), kw("ret"), ret.clone()]);
                        !is_invalid(&spec_conform_value(&fn_spec, &m))
                    };
                    if !ret_ok || !fn_ok {
                        result = V::Bool(false);
                    }
                    ret_ok && fn_ok
                }
            };
            if !ok {
                fail_args = args;
                break;
            }
        }
        let mut ret = vec![kw("result"), result, kw("num-tests"), V::Int(n)];
        if !matches!(fail_args, V::Nil) {
            ret.push(kw("fail"));
            ret.push(fail_args);
        }
        mapv(vec![kw("sym"), name.clone(), kw("clojure.spec.test.check/ret"), mapv(ret)])
    };
    listv(names.iter().map(check_one).collect())
}

pub fn stest_summarize_results(a: &[V]) -> V {
    let results = items(&a[0]);
    let passed = results
        .iter()
        .filter(|r| matches!(c_get(&[c_get(&[(*r).clone(), kw("clojure.spec.test.check/ret")]), kw("result")]), V::Bool(true)))
        .count();
    mapv(vec![kw("total"), V::Int(results.len() as i64), kw("check-passed"), V::Int(passed as i64)])
}
