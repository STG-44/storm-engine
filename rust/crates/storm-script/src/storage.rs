//! Persistent declarations and bounded array storage. References never own cells.
use crate::{Host, Program, Type, Value, Variable, World, segments::Segments};
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use storm_core::{AttributeStore, EntityId};

pub(crate) const MAX_ELEMENTS: usize = 4096;
const MAX_ARRAY_CELLS: usize = 16384;

#[derive(Debug)]
pub(crate) struct ArrayIndexFault {
    index: i32,
    length: usize,
}

impl std::fmt::Display for ArrayIndexFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "invalid array index {} (size {})",
            self.index, self.length
        )
    }
}

impl std::error::Error for ArrayIndexFault {}

#[derive(Clone, Default)]
pub(crate) struct Budget(Rc<Cell<usize>>);
impl Budget {
    fn reserve(&self, count: usize) -> Result<()> {
        ensure!(
            count <= MAX_ARRAY_CELLS - self.0.get(),
            "script array cell budget"
        );
        self.0.set(self.0.get() + count);
        Ok(())
    }
}

#[derive(Clone)]
pub struct Array(Rc<ArrayData>);
struct ArrayData {
    kind: Type,
    cells: RefCell<Vec<Variable>>,
    budget: Budget,
    world: World,
}
impl Drop for ArrayData {
    fn drop(&mut self) {
        self.budget
            .0
            .set(self.budget.0.get() - self.cells.get_mut().len());
    }
}
impl std::fmt::Debug for Array {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Array")
            .field("kind", &self.0.kind)
            .finish_non_exhaustive()
    }
}
impl PartialEq for Array {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}
impl Array {
    pub(crate) fn world(&self) -> &World {
        &self.0.world
    }
    fn new(kind: Type, count: usize, world: &World, budget: &Budget) -> Result<Self> {
        ensure!(
            count > 0 && count <= MAX_ELEMENTS,
            "script array size limit"
        );
        budget.reserve(count)?;
        let cells = (0..count)
            .map(|_| initial(kind, world).map(Variable::new))
            .collect::<Result<_>>();
        match cells {
            Ok(cells) => Ok(Self(Rc::new(ArrayData {
                kind,
                cells: RefCell::new(cells),
                budget: budget.clone(),
                world: world.clone(),
            }))),
            Err(error) => {
                budget.0.set(budget.0.get() - count);
                Err(error)
            }
        }
    }
    pub fn len(&self) -> usize {
        self.0.cells.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Read the current value of an element without copying its attribute tree.
    pub fn element_value(&self, index: i32) -> Result<Value> {
        self.element(index)?.value()
    }
    pub(crate) fn element(&self, index: i32) -> Result<Variable> {
        let index = usize::try_from(index).context("negative array index")?;
        self.0
            .cells
            .borrow()
            .get(index)
            .cloned()
            .context("invalid array index")
    }

    pub(crate) fn script_element(&self, index: i32) -> Result<Variable> {
        self.element(index).map_err(|_| {
            ArrayIndexFault {
                index,
                length: self.len(),
            }
            .into()
        })
    }
    pub(crate) fn resize(&self, count: i32) -> Result<()> {
        self.resize_with(count, |kind| initial(kind, &self.0.world))
    }
    pub(crate) fn resize_in(&self, count: i32, store: &mut AttributeStore) -> Result<()> {
        self.resize_with(count, |kind| {
            if kind == Type::Object {
                Ok(Value::Object(self.0.world.new_array_object(store)?))
            } else {
                Ok(kind.initial())
            }
        })
    }
    fn resize_with(
        &self,
        count: i32,
        mut allocate: impl FnMut(Type) -> Result<Value>,
    ) -> Result<()> {
        let count = usize::try_from(count).context("negative array size")?;
        ensure!(
            count > 0 && count <= MAX_ELEMENTS,
            "script array size limit"
        );
        let old = self.len();
        if count > old {
            let additional = count - old;
            self.0.budget.reserve(additional)?;
            let cells = (0..additional)
                .map(|_| allocate(self.0.kind).map(Variable::new))
                .collect::<Result<Vec<_>>>();
            match cells {
                Ok(cells) => self.0.cells.borrow_mut().extend(cells),
                Err(error) => {
                    self.0.budget.0.set(self.0.budget.0.get() - additional);
                    return Err(error);
                }
            }
        } else if count < old {
            self.0.cells.borrow_mut().truncate(count);
            self.0.budget.0.set(self.0.budget.0.get() - (old - count));
        }
        Ok(())
    }
}

pub(crate) struct Declaration {
    pub kind: Type,
    pub elements: usize,
    pub initial: Vec<Value>,
}
impl Declaration {
    pub fn allocate(&self, world: &World, budget: &Budget) -> Result<Variable> {
        // DATA::SetType treats both [0] and [1] as a scalar.
        let value = if self.elements > 1 {
            let array = Array::new(self.kind, self.elements, world, budget)?;
            for (index, value) in self.initial.iter().enumerate() {
                array.element(index as i32)?.assign(value.clone(), true)?;
            }
            Value::Array(array)
        } else {
            self.initial
                .first()
                .cloned()
                .map(Ok)
                .unwrap_or_else(|| initial(self.kind, world))?
        };
        Ok(Variable::new(value))
    }
}
fn initial(kind: Type, world: &World) -> Result<Value> {
    Ok(if kind == Type::Object {
        Value::Object(world.object(EntityId::INVALID)?)
    } else {
        kind.initial()
    })
}

pub(crate) struct State {
    pub world: World,
    pub budget: Budget,
    pub segments: RefCell<Segments>,
    // Native COMPILER shares EX across script invocations and events.
    expression: RefCell<Value>,
    // COMPILER starts with bEntityUpdate=true; calls/events share the flag.
    pub entity_update: Cell<bool>,
}
impl State {
    pub fn load_libraries(program: &Program, host: &mut impl Host) -> Result<()> {
        for library in &program.libraries {
            host.load_library(&library.name).with_context(|| {
                format!(
                    "{}:{}:{}: #libriary {}",
                    library.file, library.line, library.column, library.name
                )
            })?;
        }
        Ok(())
    }

    pub fn new(program: &Program, host: &mut impl Host) -> Result<Self> {
        Self::load_libraries(program, host)?;
        let world = host.world();
        let budget = Budget::default();
        let mut segments = Segments::default();
        segments.insert(program, Segments::allocate(program, &world, &budget)?);
        Ok(Self {
            world,
            budget,
            segments: RefCell::new(segments),
            expression: RefCell::new(Value::Void),
            entity_update: Cell::new(true),
        })
    }

    pub fn set_expression(&self, value: Value) {
        // Branches cannot interpret whole objects or arrays as conditions.
        // Do not extend the lifetime of the source's attribute tree or cells.
        self.expression.replace(match value {
            Value::Object(_) | Value::Array(_) => Value::Void,
            value => value,
        });
    }

    pub fn expression_condition(&self) -> Result<i32> {
        let mut value = self.expression.borrow_mut();
        let condition = value.condition_integer()?;
        // DATA::Convert follows a ref and changes its referent in place.
        if !matches!(*value, Value::Reference(_)) {
            *value = Value::Int(condition);
        }
        Ok(condition)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Slot {
    Local(usize),
    Global(usize, Type),
}
impl Slot {
    pub fn variable(&self, locals: &[Variable], state: &State) -> Result<Variable> {
        match self {
            Self::Local(i) => Ok(locals[*i].clone()),
            Self::Global(i, _) => state.segments.borrow().variable(*i),
        }
    }
}
