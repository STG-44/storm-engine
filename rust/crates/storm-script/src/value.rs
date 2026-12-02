use crate::objects::{AttributeReference, Object, Reference};
use anyhow::{Result, bail, ensure};

// Decoded UTF-8 dialogue in the original scripts includes literals over 4 KiB.
pub const MAX_STRING: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Int,
    Ptr,
    Float,
    String,
    Object,
    Reference,
    AReference,
    Void,
    Array,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i32),
    /// Original VAR_PTR bits. Never interpreted as a Rust memory address.
    Ptr(u64),
    Float(f32),
    String(String),
    Object(Object),
    Reference(Reference),
    AReference(Option<AttributeReference>),
    Void,
    Array(crate::storage::Array),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl Type {
    pub(crate) fn initial(self) -> Value {
        match self {
            Self::Int => Value::Int(0),
            Self::Ptr => Value::Ptr(0),
            Self::Float => Value::Float(0.0),
            Self::String => Value::String(String::new()),
            Self::Reference => Value::Reference(Reference::default()),
            Self::AReference => Value::AReference(None),
            Self::Array | Self::Object => unreachable!("objects require a world"),
            Self::Void => Value::Void,
        }
    }
}

impl Value {
    pub fn kind(&self) -> Type {
        match self {
            Self::Int(_) => Type::Int,
            Self::Ptr(_) => Type::Ptr,
            Self::Float(_) => Type::Float,
            Self::String(_) => Type::String,
            Self::Object(_) => Type::Object,
            Self::Reference(_) => Type::Reference,
            Self::AReference(_) => Type::AReference,
            Self::Void => Type::Void,
            Self::Array(_) => Type::Array,
        }
    }

    pub fn integer(&self) -> Result<i32> {
        match self {
            Self::Int(v) => Ok(*v),
            Self::Ptr(v) => Ok(*v as i32),
            Self::Float(v) => {
                let truncated = v.trunc() as f64;
                ensure!(
                    truncated >= i32::MIN as f64 && truncated <= i32::MAX as f64,
                    "float outside portable integer conversion range"
                );
                Ok(*v as i32)
            }
            // DATA::Convert uses from_chars: no leading whitespace or '+'.
            Self::String(s) => {
                let start = usize::from(s.starts_with('-'));
                let end = start
                    + s.as_bytes()[start..]
                        .iter()
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                Ok(s[..end].parse().unwrap_or(0))
            }
            _ => bail!("non-scalar value in integer conversion"),
        }
    }

    pub fn text(&self) -> Result<&str> {
        match self {
            Self::String(s) => Ok(s),
            _ => bail!("expected string, received {:?}", self.kind()),
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if let Self::String(s) = self {
            ensure!(
                s.len() <= MAX_STRING && !s.contains('\0'),
                "script string limit or NUL"
            );
        }
        Ok(())
    }

    pub(crate) fn truth(&self) -> Result<bool> {
        Ok(match self {
            Self::Int(v) => *v != 0,
            Self::Ptr(v) => *v != 0,
            Self::Float(v) => *v != 0.0,
            Self::String(s) => !s.is_empty(),
            _ => bail!("non-scalar condition"),
        })
    }

    pub(crate) fn negate(self) -> Result<Self> {
        Ok(match self {
            Self::Int(v) => Self::Int(v.wrapping_neg()),
            Self::Float(v) => Self::Float(-v),
            // DATA::Inverse leaves non-numeric scalars unchanged.
            Self::String(_) | Self::Ptr(_) => self,
            _ => bail!("non-scalar unary operand"),
        })
    }

    pub(crate) fn not(self) -> Result<Self> {
        // DATA::Neg's string conversion overwrites its intended emptiness
        // result. Preserve that bug; floats truncate before testing.
        if matches!(self, Self::String(_)) {
            return Ok(Self::Int(self.integer()?));
        }
        Ok(Self::Int(i32::from(self.integer()? == 0)))
    }

    pub(crate) fn binary(mut self, op: Op, rhs: Self, fuel: &mut u64) -> Result<Self> {
        if op == Op::Pow {
            let Self::Int(exponent) = rhs else {
                bail!("power requires an integer exponent")
            };
            ensure!(
                matches!(self, Self::Int(_) | Self::Float(_)),
                "numeric power base required"
            );
            let base = self.clone();
            if exponent == 0 {
                return Ok(if matches!(self, Self::Int(_)) {
                    Self::Int(1)
                } else {
                    Self::Float(1.0)
                });
            }
            // Preserve DATA::Power's negative-exponent loop, including -1.
            for _ in 1..exponent.unsigned_abs() {
                crate::spend(fuel)?;
                self = if exponent > 0 {
                    self.binary(Op::Mul, base.clone(), fuel)?
                } else {
                    let one = if matches!(base, Self::Int(_)) {
                        Self::Int(1)
                    } else {
                        Self::Float(1.0)
                    };
                    one.binary(Op::Div, base.clone(), fuel)?
                };
            }
            return Ok(self);
        }
        if op == Op::Add && (matches!(self, Self::String(_)) || matches!(rhs, Self::String(_))) {
            // DATA::Plus appends an aref's scalar text, if it has one.
            let rhs = match (&self, rhs) {
                (Self::String(_), Self::AReference(reference)) => Self::String(
                    reference
                        .map(|attribute| attribute.value())
                        .transpose()?
                        .unwrap_or_default(),
                ),
                (Self::String(_), Self::Float(value)) => Self::String(format_appended_float(value)),
                (_, value) => value,
            };
            let stringify = |v: Self| -> Result<String> {
                match v {
                    Self::String(s) => Ok(s),
                    Self::Int(n) => Ok(n.to_string()),
                    _ => bail!("unsupported string concatenation operand {:?}", v.kind()),
                }
            };
            let mut a = stringify(self)?;
            let b = stringify(rhs)?;
            ensure!(a.len() + b.len() <= MAX_STRING, "script string limit");
            a.push_str(&b);
            return Ok(Self::String(a));
        }
        if matches!(op, Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge) {
            if let Self::Ptr(n) = self {
                self = Self::Int(n as i32);
            }
            if let (Self::String(a), Self::String(b)) = (&self, &rhs) {
                // ichar_traits folds individual bytes in the native C locale.
                let order = a
                    .bytes()
                    .map(|byte| byte.to_ascii_uppercase())
                    .cmp(b.bytes().map(|byte| byte.to_ascii_uppercase()));
                return Ok(Self::Int(i32::from(match op {
                    Op::Eq => order.is_eq(),
                    Op::Ne => !order.is_eq(),
                    Op::Lt => order.is_lt(),
                    Op::Le => !order.is_gt(),
                    Op::Gt => order.is_gt(),
                    Op::Ge => !order.is_lt(),
                    _ => unreachable!(),
                })));
            }
            if matches!(self, Self::String(_)) && matches!(rhs, Self::Int(_) | Self::Float(_)) {
                self = self.convert(rhs.kind())?;
            }
            // DATA::CompareAndSetResult clears numeric-left string comparisons.
            if matches!(self, Self::Int(_) | Self::Float(_)) && matches!(rhs, Self::String(_)) {
                return Ok(Self::Int(0));
            }
        }
        if let (Self::Int(a), Self::Int(b)) = (&self, &rhs) {
            return Ok(Self::Int(match op {
                Op::Add => a.wrapping_add(*b),
                Op::Sub => a.wrapping_sub(*b),
                Op::Mul => a.wrapping_mul(*b),
                Op::Div | Op::Mod => {
                    ensure!(*b != 0, "divide by zero");
                    ensure!(!(*a == i32::MIN && *b == -1), "integer division overflow");
                    if op == Op::Div { a / b } else { a % b }
                }
                Op::Eq => i32::from(a == b),
                Op::Ne => i32::from(a != b),
                Op::Lt => i32::from(a < b),
                Op::Le => i32::from(a <= b),
                Op::Gt => i32::from(a > b),
                Op::Ge => i32::from(a >= b),
                Op::And => i32::from(*a != 0 && *b != 0),
                Op::Or => i32::from(*a != 0 || *b != 0),
                Op::Pow => unreachable!(),
            }));
        }
        let number = |v: &Self| -> Result<f32> {
            match v {
                Self::Int(n) => Ok(*n as f32),
                Self::Float(n) => Ok(*n),
                Self::Ptr(n) if matches!(op, Op::And | Op::Or) => Ok(f32::from(*n != 0)),
                _ => bail!("unsupported operand {:?}", v.kind()),
            }
        };
        let a = number(&self)?;
        let b = number(&rhs)?;
        let value = match op {
            Op::Add => a + b,
            Op::Sub => a - b,
            Op::Mul => a * b,
            Op::Div => {
                ensure!(b != 0.0, "divide by zero");
                a / b
            }
            Op::Mod => {
                ensure!(b != 0.0, "divide by zero");
                if let Self::Int(n) = self {
                    let divisor = Self::Float(b.floor()).integer()?;
                    return Self::Int(n).binary(Op::Mod, Self::Int(divisor), fuel);
                }
                (a / b).floor()
            }
            Op::Eq => return Ok(Self::Int(i32::from(a == b))),
            Op::Ne => return Ok(Self::Int(i32::from(a != b))),
            Op::Lt => return Ok(Self::Int(i32::from(a < b))),
            Op::Le => return Ok(Self::Int(i32::from(a <= b))),
            Op::Gt => return Ok(Self::Int(i32::from(a > b))),
            Op::Ge => return Ok(Self::Int(i32::from(a >= b))),
            Op::And => return Ok(Self::Int(i32::from(a != 0.0 && b != 0.0))),
            Op::Or => return Ok(Self::Int(i32::from(a != 0.0 || b != 0.0))),
            Op::Pow => unreachable!(),
        };
        Ok(Self::Float(value))
    }
}

fn format_appended_float(value: f32) -> String {
    if !value.is_finite() {
        return storm_core::format_float(value);
    }
    // DATA::Plus uses {fmt}'s shortest f32 representation, with even
    // rounding for ties and exponent notation outside [-4, 16).
    let shortest = format!("{value:e}");
    let (mantissa, _) = shortest
        .split_once('e')
        .expect("finite scientific notation");
    let decimals = mantissa
        .split_once('.')
        .map_or(0, |(_, digits)| digits.len());
    let rounded = format!("{:.decimals$e}", f64::from(value));
    let (mantissa, exponent) = rounded.split_once('e').expect("finite scientific notation");
    let exponent: i32 = exponent.parse().expect("formatted exponent");
    if !(-4..16).contains(&exponent) {
        return format!("{mantissa}e{exponent:+03}");
    }
    let decimal: f64 = rounded.parse().expect("formatted decimal");
    let precision = (decimals as i32 - exponent).max(0) as usize;
    format!("{decimal:.precision$}")
}
