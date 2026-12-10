//! Calendar learning and workload declarations.
//!
//! This module learns recurring time-of-week and time-of-month traffic shapes.
//! Operator-declared workloads are recorded as expected context, not as a
//! mechanism for suppressing or hiding observations. A declared workload is
//! always visible in reports and retains its provenance.

use crate::{CountModelFit, CountMoments, fit_count_model};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const WEEK_SLOTS: usize = 7 * 24;
const MONTH_SLOTS: usize = 31 * 24;
const SCHEMA: u32 = 3;
const MAX_DECLARATIONS: usize = 512;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Recurrence {
    Daily,
    Weekly {
        weekday: u8,
    },
    MonthlyDay {
        day: u8,
    },
    MonthEnd,
    /// Explicit operator-declared recurring window, independent of calendar recurrence.
    EveryNDays {
        interval_days: u16,
        anchor_day: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkloadDeclaration {
    pub id: String,
    pub description: String,
    pub recurrence: Recurrence,
    pub start_hour: u8,
    pub duration_hours: u8,
    pub expected_services: Vec<String>,
    pub declared_by: String,
    pub declared_at_secs: u64,
    pub notes: Option<String>,
}

impl WorkloadDeclaration {
    pub fn validate(&self) -> io::Result<()> {
        if self.id.is_empty()
            || self.id.len() > 96
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workload id must be 1..=96 ASCII alphanumeric/._- characters",
            ));
        }
        if self.description.len() > 512
            || self.declared_by.len() > 128
            || self.expected_services.len() > 64
            || self
                .expected_services
                .iter()
                .any(|service| service.is_empty() || service.len() > 128)
            || self.notes.as_ref().is_some_and(|notes| notes.len() > 1_024)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workload declaration exceeds field bounds",
            ));
        }
        if self.start_hour > 23 || !(1..=24).contains(&self.duration_hours) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workload start_hour must be 0..=23 and duration_hours 1..=24",
            ));
        }
        match self.recurrence {
            Recurrence::Weekly { weekday } if weekday > 6 => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "weekday must be 0..=6 (Monday=0)",
                ));
            }
            Recurrence::MonthlyDay { day } if !(1..=31).contains(&day) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "monthly day must be 1..=31",
                ));
            }
            Recurrence::EveryNDays {
                interval_days: 0, ..
            } => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "interval_days must be nonzero",
                ));
            }
            _ => {}
        }
        Ok(())
    }

    pub fn active_at(&self, timestamp_secs: u64) -> bool {
        let hour_of_day = ((timestamp_secs / 3600) % 24) as u8;
        let offset = (hour_of_day + 24 - self.start_hour) % 24;
        if offset >= self.duration_hours {
            return false;
        }
        // Evaluate recurrence against the scheduled start day, not the
        // current day, so windows crossing midnight remain active.
        let start_secs = timestamp_secs.saturating_sub(u64::from(offset) * 3600);
        let days = start_secs / 86_400;
        match self.recurrence {
            Recurrence::Daily => true,
            Recurrence::Weekly { weekday } => ((days + 3) % 7) as u8 == weekday,
            Recurrence::MonthlyDay { day } => utc_day_of_month(start_secs) == Some(day),
            Recurrence::MonthEnd => is_month_end(start_secs),
            Recurrence::EveryNDays {
                interval_days,
                anchor_day,
            } => days >= anchor_day && (days - anchor_day).is_multiple_of(u64::from(interval_days)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Slot {
    observations: u64,
    packets: u64,
    moments: CountMoments,
    bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CalendarState {
    schema: u32,
    week: Vec<Slot>,
    month: Vec<Slot>,
    month_end: Vec<Slot>,
    declarations: BTreeMap<String, WorkloadDeclaration>,
    executions: BTreeMap<String, WorkloadExecution>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarSlotSummary {
    pub slot: usize,
    pub observations: u64,
    pub packets: u64,
    pub mean_packets: Option<f64>,
    pub sample_variance_packets: Option<f64>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarSnapshot {
    pub week: Vec<CalendarSlotSummary>,
    pub month: Vec<CalendarSlotSummary>,
    pub month_end: Vec<CalendarSlotSummary>,
    pub declarations: Vec<WorkloadDeclaration>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum CalendarAssessmentKind {
    InsufficientData,
    WithinDescriptiveBand,
    AboveDescriptiveBand,
    BelowDescriptiveBand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarAssessment {
    pub kind: CalendarAssessmentKind,
    pub baseline_source: Option<String>,
    pub observations: u64,
    pub mean_packets: Option<f64>,
    pub standard_deviation_packets: Option<f64>,
    /// Candidate count family only; not a calibrated tail probability.
    pub count_model: Option<CountModelFit>,
    pub observed_packets: u64,
    pub lower_descriptive_packets: Option<f64>,
    pub upper_descriptive_packets: Option<f64>,
    pub active_workloads: Vec<ExpectedWorkload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedWorkload {
    pub id: String,
    pub description: String,
    pub active: bool,
    pub expected_services: Vec<String>,
    pub declared_by: String,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkloadExecution {
    pub id: String,
    pub description: String,
    pub state: ExecutionState,
    pub start_time_secs: u64,
    pub expected_duration_hours: u64,
    pub actual_duration_hours: Option<u64>,
    pub declared_by: String,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ExecutionState {
    #[default]
    Declared,
    Scheduled,
    Active,
    Overrun,
    Completed,
    Cancelled,
    Missed,
}

#[derive(Debug)]
pub struct TrafficCalendar {
    state: CalendarState,
    path: PathBuf,
}

impl TrafficCalendar {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        crate::sweep_tmp(&path);
        let state = if path.exists() {
            let state: CalendarState = serde_json::from_slice(&crate::read_bounded(
                &path,
                crate::MAX_CALENDAR_STATE_BYTES,
            )?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if state.schema != SCHEMA
                || state.week.len() != WEEK_SLOTS
                || state.month.len() != MONTH_SLOTS
                || state.month_end.len() != 24
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "traffic calendar schema mismatch",
                ));
            }
            let slots_valid = state
                .week
                .iter()
                .chain(&state.month)
                .chain(&state.month_end)
                .all(|slot| {
                    slot.observations == slot.moments.observations() && slot.moments.is_valid()
                });
            let declarations_valid = state
                .declarations
                .iter()
                .all(|(id, declaration)| id == &declaration.id && declaration.validate().is_ok());
            let executions_valid = state
                .executions
                .iter()
                .all(|(id, execution)| id == &execution.id);
            if !slots_valid
                || !declarations_valid
                || !executions_valid
                || state.declarations.len() > MAX_DECLARATIONS
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "traffic calendar contains invalid persisted state",
                ));
            }
            state
        } else {
            CalendarState {
                schema: SCHEMA,
                week: vec![Slot::default(); WEEK_SLOTS],
                month: vec![Slot::default(); MONTH_SLOTS],
                month_end: vec![Slot::default(); 24],
                declarations: BTreeMap::new(),
                executions: BTreeMap::new(),
            }
        };
        Ok(Self { state, path })
    }

    /// Feed a known service, deployment, batch job or recurring workload before it runs.
    /// Replacing a declaration with the same ID updates its operator-provided context.
    pub fn declare_workload(&mut self, declaration: WorkloadDeclaration) -> io::Result<()> {
        declaration.validate()?;
        if !self.state.declarations.contains_key(&declaration.id)
            && self.state.declarations.len() >= MAX_DECLARATIONS
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workload declaration limit reached",
            ));
        }
        self.state
            .declarations
            .insert(declaration.id.clone(), declaration);
        Ok(())
    }

    pub fn remove_workload(&mut self, id: &str) -> bool {
        self.state.declarations.remove(id).is_some()
    }

    /// Record that a workload execution has begun. Creates a new execution
    /// record in the Scheduled state. Replaces any existing execution with
    /// the same ID.
    pub fn declare_execution(&mut self, execution: WorkloadExecution) -> io::Result<()> {
        if execution.state != ExecutionState::Scheduled {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution must start in Scheduled state",
            ));
        }
        if execution.start_time_secs == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution start_time_secs must be nonzero",
            ));
        }
        // F-62: a start time far in the past cannot be a scheduled execution
        // and would immediately transition to Active. 24 h tolerance covers
        // clock skew and operator backfill.
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        if execution.start_time_secs.saturating_add(86_400) < now_secs {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution start_time_secs is too far in the past",
            ));
        }
        // Bound expected duration and use checked arithmetic to prevent overflow.
        // 8760 hours = 1 year; arbitrary but conservative.
        if execution.expected_duration_hours == 0 || execution.expected_duration_hours > 8760 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution expected_duration_hours must be 1..=8760",
            ));
        }
        // Validate start_time + expected_duration_hours won't overflow u64.
        let _expected_end = execution
            .start_time_secs
            .checked_add(execution.expected_duration_hours * 3600)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "execution start_time + duration overflows",
                )
            })?;
        if self.state.executions.len() >= MAX_DECLARATIONS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution limit reached",
            ));
        }
        self.state
            .executions
            .insert(execution.id.clone(), execution);
        Ok(())
    }

    /// Transition an execution to a new state.
    pub fn transition_execution(
        &mut self,
        id: &str,
        new_state: ExecutionState,
    ) -> Result<(), io::Error> {
        match new_state {
            ExecutionState::Active => {
                let Some(mut e) = self.state.executions.get(id).cloned() else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "execution not found",
                    ));
                };
                if e.state != ExecutionState::Scheduled {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid transition",
                    ));
                }
                e.state = ExecutionState::Active;
                e.start_time_secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_secs();
                self.state.executions.insert(id.to_string(), e);
                Ok(())
            }
            ExecutionState::Overrun => {
                let Some(mut e) = self.state.executions.get(id).cloned() else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "execution not found",
                    ));
                };
                if e.state != ExecutionState::Active {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid transition",
                    ));
                }
                e.state = ExecutionState::Overrun;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_secs();
                let expected = e
                    .expected_duration_hours
                    .saturating_mul(3600)
                    .saturating_add(e.start_time_secs);
                e.actual_duration_hours = if now > expected {
                    Some((now - expected) / 3600)
                } else {
                    None
                };
                self.state.executions.insert(id.to_string(), e);
                Ok(())
            }
            ExecutionState::Completed => {
                let Some(mut e) = self.state.executions.get(id).cloned() else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "execution not found",
                    ));
                };
                if e.state != ExecutionState::Active {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid transition",
                    ));
                }
                e.state = ExecutionState::Completed;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_secs();
                let expected = e
                    .expected_duration_hours
                    .saturating_mul(3600)
                    .saturating_add(e.start_time_secs);
                e.actual_duration_hours = if now > expected {
                    Some((now - expected) / 3600)
                } else {
                    None
                };
                self.state.executions.insert(id.to_string(), e);
                Ok(())
            }
            ExecutionState::Cancelled => {
                let Some(mut e) = self.state.executions.get(id).cloned() else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "execution not found",
                    ));
                };
                if e.state == ExecutionState::Completed {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid transition",
                    ));
                }
                e.state = ExecutionState::Cancelled;
                self.state.executions.insert(id.to_string(), e);
                Ok(())
            }
            ExecutionState::Missed => {
                let Some(mut e) = self.state.executions.get(id).cloned() else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "execution not found",
                    ));
                };
                if e.state != ExecutionState::Scheduled {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid transition",
                    ));
                }
                e.state = ExecutionState::Missed;
                self.state.executions.insert(id.to_string(), e);
                Ok(())
            }
            ExecutionState::Scheduled | ExecutionState::Declared => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid transition",
            )),
        }
    }

    /// Get the current execution state for a given execution ID.
    pub fn execution_state(&self, id: &str) -> Option<ExecutionState> {
        self.state.executions.get(id).map(|e| e.state)
    }

    /// Get the full execution record for a given ID.
    pub fn execution(&self, id: &str) -> Option<&WorkloadExecution> {
        self.state.executions.get(id)
    }

    /// Aggregate an hourly traffic observation into recurring calendar slots.
    /// weekday is UTC Monday=0; timestamps must be Unix UTC seconds.
    pub fn observe_hour(&mut self, timestamp_secs: u64, packets: u64, bytes: u64) {
        let hour = timestamp_secs / 3600;
        let hour_of_day = (hour % 24) as usize;
        let weekday = ((timestamp_secs / 86_400 + 3) % 7) as usize;
        let week_slot = weekday * 24 + hour_of_day;
        add(&mut self.state.week[week_slot], packets, bytes);
        if let Some(day) = utc_day_of_month(timestamp_secs) {
            let month_slot = (usize::from(day) - 1) * 24 + hour_of_day;
            add(&mut self.state.month[month_slot], packets, bytes);
        }
        if is_month_end(timestamp_secs) {
            add(&mut self.state.month_end[hour_of_day], packets, bytes);
        }
    }

    /// Operator context matching the supplied time. Declarations never erase samples.
    pub fn expected_workloads(&self, timestamp_secs: u64) -> Vec<ExpectedWorkload> {
        self.state
            .declarations
            .values()
            .map(|d| ExpectedWorkload {
                id: d.id.clone(),
                description: d.description.clone(),
                active: d.active_at(timestamp_secs),
                expected_services: d.expected_services.clone(),
                declared_by: d.declared_by.clone(),
                notes: d.notes.clone(),
            })
            .collect()
    }

    /// Compare a new hourly count with recurring history. Monthly day-of-month
    /// history takes precedence when it has enough samples (useful for month-end
    /// jobs); otherwise the hour-of-week profile is used. The current mean +/-
    /// sigma band is descriptive only, not a calibrated prediction interval.
    /// The count-family fit is diagnostic and does not establish goodness-of-fit.
    pub fn assess(
        &self,
        timestamp_secs: u64,
        observed_packets: u64,
        min_observations: u64,
        sigma: f64,
    ) -> CalendarAssessment {
        let min_observations = min_observations.max(2);
        let hour = (timestamp_secs / 3600 % 24) as usize;
        let weekday = ((timestamp_secs / 86_400 + 3) % 7) as usize;
        let weekly = &self.state.week[weekday * 24 + hour];
        let monthly = utc_day_of_month(timestamp_secs)
            .map(|day| &self.state.month[(usize::from(day) - 1) * 24 + hour]);
        let month_end = &self.state.month_end[hour];
        let selected = (is_month_end(timestamp_secs) && month_end.observations >= min_observations)
            .then_some(("month-end", month_end))
            .or_else(|| {
                monthly
                    .filter(|slot| slot.observations >= min_observations)
                    .map(|slot| ("hour-of-month", slot))
            })
            .or_else(|| {
                (weekly.observations >= min_observations).then_some(("hour-of-week", weekly))
            });
        let active_workloads = self.expected_workloads(timestamp_secs);
        let Some((source, slot)) = selected else {
            return CalendarAssessment {
                kind: CalendarAssessmentKind::InsufficientData,
                baseline_source: None,
                observations: monthly.map_or(weekly.observations, |m| m.observations),
                mean_packets: None,
                standard_deviation_packets: None,
                count_model: None,
                observed_packets,
                lower_descriptive_packets: None,
                upper_descriptive_packets: None,
                active_workloads,
            };
        };
        let mean = slot.moments.mean();
        let variance = slot.moments.sample_variance().unwrap_or(0.0);
        let stddev = variance.sqrt();
        let count_model = fit_count_model(slot.observations, mean, variance);
        let spread = if sigma.is_finite() {
            sigma.max(0.0) * stddev
        } else {
            0.0
        };
        let lower = (mean - spread).max(0.0);
        let upper = mean + spread;
        let observed = observed_packets as f64;
        let kind = if observed > upper {
            CalendarAssessmentKind::AboveDescriptiveBand
        } else if observed < lower {
            CalendarAssessmentKind::BelowDescriptiveBand
        } else {
            CalendarAssessmentKind::WithinDescriptiveBand
        };
        CalendarAssessment {
            kind,
            baseline_source: Some(source.to_string()),
            observations: slot.observations,
            mean_packets: Some(mean),
            standard_deviation_packets: Some(stddev),
            count_model: Some(count_model),
            observed_packets,
            lower_descriptive_packets: Some(lower),
            upper_descriptive_packets: Some(upper),
            active_workloads,
        }
    }

    pub fn snapshot(&self) -> CalendarSnapshot {
        CalendarSnapshot {
            week: summaries(&self.state.week),
            month: summaries(&self.state.month),
            month_end: summaries(&self.state.month_end),
            declarations: self.state.declarations.values().cloned().collect(),
        }
    }

    /// Persist declarations and learned calendar atomically.
    pub fn flush(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec(&self.state)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        // F-60: unique temp name (see Discovery::flush) — a fixed `.tmp` lets
        // two concurrent flushes interleave and publish a mixed file.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut tmp = self.path.clone();
        tmp.set_file_name(format!(
            ".{}.{}.tmp",
            self.path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("calendar"),
            nanos
        ));
        {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)?;
            use std::io::Write;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        fs::rename(&tmp, &self.path)?;
        if let Some(parent) = self.path.parent() {
            fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    }
}

fn add(slot: &mut Slot, packets: u64, bytes: u64) {
    if slot.observations == u64::MAX {
        return;
    }
    slot.observations = slot.observations.saturating_add(1);
    slot.packets = slot.packets.saturating_add(packets);
    slot.bytes = slot.bytes.saturating_add(bytes);
    slot.moments.push(packets);
}

fn summaries(slots: &[Slot]) -> Vec<CalendarSlotSummary> {
    slots
        .iter()
        .enumerate()
        .map(|(slot, value)| CalendarSlotSummary {
            slot,
            observations: value.observations,
            packets: value.packets,
            mean_packets: (value.observations > 0).then(|| value.moments.mean()),
            sample_variance_packets: value.moments.sample_variance(),
            bytes: value.bytes,
        })
        .collect()
}

fn utc_day_of_month(timestamp_secs: u64) -> Option<u8> {
    let days = timestamp_secs / 86_400;
    let z = i64::try_from(days).ok()?.checked_add(719_468)?;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    let _ = year;
    u8::try_from(day).ok()
}

fn is_month_end(timestamp_secs: u64) -> bool {
    let day = timestamp_secs / 86_400;
    let next = (day + 1).saturating_mul(86_400);
    match (utc_day_of_month(timestamp_secs), utc_day_of_month(next)) {
        (Some(current), Some(following)) => following < current,
        (Some(current), None) => current >= 28,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    fn path() -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("rs-calendar-{n}.json"))
    }
    #[test]
    fn weekly_and_month_end_workloads_are_declared_context() {
        let p = path();
        let mut c = TrafficCalendar::open(&p).unwrap();
        c.declare_workload(WorkloadDeclaration {
            id: "month-end-billing".into(),
            description: "Monthly billing run".into(),
            recurrence: Recurrence::MonthEnd,
            start_hour: 22,
            duration_hours: 3,
            expected_services: vec!["billing-worker".into()],
            declared_by: "operator".into(),
            declared_at_secs: 1_700_000_000,
            notes: None,
        })
        .unwrap();
        let feb_29_2024_23 = 1_709_247_600;
        assert!(
            c.expected_workloads(feb_29_2024_23)
                .iter()
                .any(|w| w.id == "month-end-billing" && w.active)
        );
        c.observe_hour(feb_29_2024_23, 100, 10_000);
        assert!(c.snapshot().month.iter().any(|s| s.observations > 0));
        c.flush().unwrap();
        let reopened = TrafficCalendar::open(&p).unwrap();
        assert_eq!(reopened.snapshot().declarations.len(), 1);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn weekly_schedule_uses_monday_zero() {
        let declaration = WorkloadDeclaration {
            id: "weekly-report".into(),
            description: "Weekly report".into(),
            recurrence: Recurrence::Weekly { weekday: 0 },
            start_hour: 1,
            duration_hours: 2,
            expected_services: vec![],
            declared_by: "ops".into(),
            declared_at_secs: 0,
            notes: None,
        };
        assert!(declaration.active_at(4 * 86_400 + 3600));
        assert!(!declaration.active_at(5 * 86_400 + 3600));
    }
    #[test]
    fn repeated_weekly_pattern_flags_outlier_but_reports_workload_context() {
        let p = path();
        let mut c = TrafficCalendar::open(&p).unwrap();
        let monday_midnight = 1_704_067_200u64;
        for week in 0..4 {
            c.observe_hour(monday_midnight + week * 7 * 86_400, 100, 10_000);
        }
        c.declare_workload(WorkloadDeclaration {
            id: "monthly-billing".into(),
            description: "Billing export".into(),
            recurrence: Recurrence::MonthEnd,
            start_hour: 0,
            duration_hours: 2,
            expected_services: vec!["billing".into()],
            declared_by: "ops".into(),
            declared_at_secs: 0,
            notes: Some("Expected monthly batch".into()),
        })
        .unwrap();
        let assessment = c.assess(monday_midnight + 4 * 7 * 86_400, 1_000, 4, 3.0);
        assert_eq!(
            assessment.kind,
            CalendarAssessmentKind::AboveDescriptiveBand
        );
        assert_eq!(assessment.baseline_source.as_deref(), Some("hour-of-week"));
        assert_eq!(assessment.observations, 4);
        assert!(assessment.upper_descriptive_packets.unwrap() < 1_000.0);
        assert!(assessment.count_model.is_some());
        let _ = fs::remove_file(p);
    }

    #[test]
    fn calendar_assessment_refuses_to_score_without_history() {
        let p = path();
        let c = TrafficCalendar::open(&p).unwrap();
        let assessment = c.assess(1_700_000_000, 50_000, 4, 3.0);
        assert_eq!(assessment.kind, CalendarAssessmentKind::InsufficientData);
        assert!(assessment.mean_packets.is_none());
        let _ = fs::remove_file(p);
    }

    #[test]
    fn one_observation_is_never_treated_as_a_baseline() {
        let p = path();
        let mut c = TrafficCalendar::open(&p).unwrap();
        let t = 1_704_067_200u64;
        c.observe_hour(t, 100, 10_000);
        let assessment = c.assess(t + 4 * 7 * 86_400, 1_000, 1, 3.0);
        assert_eq!(assessment.kind, CalendarAssessmentKind::InsufficientData);
        let _ = fs::remove_file(p);
    }
    #[test]
    fn workload_execution_duration_bounds() {
        let p = path();
        // F-62: start times must be near wall time now; use a near-future start.
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut calendar = TrafficCalendar::open(&p).unwrap();
        let id: String = "test-exec".into();
        // Valid duration accepted
        let valid = WorkloadExecution {
            id: id.clone(),
            description: "valid".into(),
            state: ExecutionState::Scheduled,
            start_time_secs: now_secs + 3_600,
            expected_duration_hours: 100,
            actual_duration_hours: None,
            declared_by: "ops".into(),
            notes: None,
        };
        assert!(calendar.declare_execution(valid).is_ok());
        // Duration of 0 rejected
        let zero = WorkloadExecution {
            id: id.clone(),
            description: "zero".into(),
            state: ExecutionState::Scheduled,
            start_time_secs: now_secs + 3_600,
            expected_duration_hours: 0,
            actual_duration_hours: None,
            declared_by: "ops".into(),
            notes: None,
        };
        assert!(calendar.declare_execution(zero).is_err());
        // Duration of 8761 rejected (exceeds 1 year)
        let one_year_plus = WorkloadExecution {
            id: id.clone(),
            description: "one-year-plus".into(),
            state: ExecutionState::Scheduled,
            start_time_secs: now_secs + 3_600,
            expected_duration_hours: 8761,
            actual_duration_hours: None,
            declared_by: "ops".into(),
            notes: None,
        };
        assert!(calendar.declare_execution(one_year_plus).is_err());
        // Duration of 8760 accepted (exactly 1 year)
        let exactly_one_year = WorkloadExecution {
            id: id.clone(),
            description: "exactly-one-year".into(),
            state: ExecutionState::Scheduled,
            start_time_secs: now_secs + 3_600,
            expected_duration_hours: 8760,
            actual_duration_hours: None,
            declared_by: "ops".into(),
            notes: None,
        };
        assert!(calendar.declare_execution(exactly_one_year).is_ok());
        // Start_time_secs == 0 rejected
        let zero_start = WorkloadExecution {
            id: id.clone(),
            description: "zero-start".into(),
            state: ExecutionState::Scheduled,
            start_time_secs: 0,
            expected_duration_hours: 100,
            actual_duration_hours: None,
            declared_by: "ops".into(),
            notes: None,
        };
        assert!(calendar.declare_execution(zero_start).is_err());
        // Overflow start_time + duration
        let overflow = WorkloadExecution {
            id: id.clone(),
            description: "overflow".into(),
            state: ExecutionState::Scheduled,
            start_time_secs: u64::MAX,
            expected_duration_hours: 1,
            actual_duration_hours: None,
            declared_by: "ops".into(),
            notes: None,
        };
        assert!(calendar.declare_execution(overflow).is_err());
        let _ = fs::remove_file(p);
    }

    /// AUD-020: oversized calendar state is rejected before parsing.
    #[test]
    fn open_rejects_oversized_state_file() {
        let p = path();
        fs::File::create(&p)
            .unwrap()
            .set_len(crate::MAX_CALENDAR_STATE_BYTES + 1)
            .unwrap();
        let err = match TrafficCalendar::open(&p) {
            Ok(_) => panic!("oversized calendar state must be rejected"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // Sparse file: metadata already exceeds the cap, so no bytes are read.
        assert!(err.to_string().contains("limit is"), "{err}");
        let _ = fs::remove_file(p);
    }
}
