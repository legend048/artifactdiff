use std::sync::{Arc, Mutex};

use rayon::{ThreadPool, ThreadPoolBuilder};

use crate::budget::BudgetTracker;
use crate::error::CompareError;

/// Bounded parallel task scheduler backed by a fixed-size Rayon pool.
///
/// Uses non-blocking task-slot reservations for backpressure: when the queue
/// limit is reached, overflow items run inline on the calling thread rather
/// than waiting on capacity held by child tasks, preventing nested deadlocks.
#[derive(Debug)]
pub struct Scheduler {
    workers: usize,
    pool: Option<ThreadPool>,
}

impl Scheduler {
    /// Construct a scheduler with at least 1 worker thread.
    pub fn new(requested_workers: usize) -> Result<Self, CompareError> {
        let workers = requested_workers.max(1);
        let pool = if workers > 1 {
            let built = ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .map_err(|e| {
                    CompareError::InvalidInput(format!("failed to build thread pool: {e}"))
                })?;
            Some(built)
        } else {
            None
        };
        Ok(Self { workers, pool })
    }

    pub fn workers(&self) -> usize {
        self.workers
    }

    /// Map `f` over `items`, returning results in input index order.
    ///
    /// On the first fatal `CompareError`, cancels `budget` cooperatively so
    /// sibling tasks exit promptly and returns that error.
    pub fn map_parallel<T, R, F>(
        &self,
        budget: &Arc<BudgetTracker>,
        items: Vec<T>,
        f: F,
    ) -> Result<Vec<R>, CompareError>
    where
        T: Send,
        R: Send,
        F: Fn(T) -> Result<R, CompareError> + Send + Sync,
    {
        let count = items.len();
        if count == 0 {
            return Ok(Vec::new());
        }

        let Some(pool) = &self.pool else {
            return run_sequential(budget, items, f);
        };
        if count == 1 {
            return run_sequential(budget, items, f);
        }

        let slots: Vec<Mutex<Option<R>>> = (0..count).map(|_| Mutex::new(None)).collect();
        let first_err: Mutex<Option<CompareError>> = Mutex::new(None);

        pool.install(|| {
            rayon::scope(|scope| {
                for (idx, item) in items.into_iter().enumerate() {
                    if budget.is_cancelled() {
                        break;
                    }
                    let slot_ref = &slots[idx];
                    let err_ref = &first_err;
                    let f_ref = &f;

                    if let Some(task_slot) = budget.try_reserve_queued_task() {
                        scope.spawn(move |_| {
                            let _guard = task_slot;
                            if budget.is_cancelled() {
                                return;
                            }
                            match f_ref(item) {
                                Ok(val) => {
                                    *slot_ref.lock().unwrap_or_else(|e| e.into_inner()) = Some(val);
                                }
                                Err(err) => {
                                    budget.cancel();
                                    let mut guard =
                                        err_ref.lock().unwrap_or_else(|e| e.into_inner());
                                    if guard.is_none() {
                                        *guard = Some(err);
                                    }
                                }
                            }
                        });
                    } else {
                        // Backpressure: execute inline to prevent nested deadlock.
                        match f_ref(item) {
                            Ok(val) => {
                                *slot_ref.lock().unwrap_or_else(|e| e.into_inner()) = Some(val);
                            }
                            Err(err) => {
                                budget.cancel();
                                let mut guard = err_ref.lock().unwrap_or_else(|e| e.into_inner());
                                if guard.is_none() {
                                    *guard = Some(err);
                                }
                                break;
                            }
                        }
                    }
                }
            });
        });

        if let Some(err) = first_err.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(err);
        }

        let mut out = Vec::with_capacity(count);
        for slot in slots {
            if let Some(val) = slot.into_inner().unwrap_or_else(|e| e.into_inner()) {
                out.push(val);
            }
        }
        Ok(out)
    }
}

fn run_sequential<T, R, F>(
    budget: &Arc<BudgetTracker>,
    items: Vec<T>,
    f: F,
) -> Result<Vec<R>, CompareError>
where
    F: Fn(T) -> Result<R, CompareError>,
{
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if budget.is_cancelled() {
            break;
        }
        match f(item) {
            Ok(val) => out.push(val),
            Err(err) => {
                budget.cancel();
                return Err(err);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use crate::budget::BudgetConfig;

    use super::*;

    #[test]
    fn parallel_map_preserves_order_for_1_and_8_workers() {
        for workers in [1usize, 8usize] {
            let sched = Scheduler::new(workers).unwrap();
            let budget = BudgetTracker::new(BudgetConfig::default());
            let items: Vec<u32> = (0..64).collect();
            let out = sched.map_parallel(&budget, items, |x| Ok(x * 3)).unwrap();
            let expected: Vec<u32> = (0..64).map(|x| x * 3).collect();
            assert_eq!(out, expected);
            assert_eq!(budget.queued_tasks(), 0);
        }
    }

    #[test]
    fn nested_map_with_tiny_queue_limit_does_not_deadlock() {
        let sched = Arc::new(Scheduler::new(4).unwrap());
        let budget = BudgetTracker::new(BudgetConfig {
            max_queued_tasks: 1,
            ..BudgetConfig::default()
        });
        let s_clone = Arc::clone(&sched);
        let b_clone = Arc::clone(&budget);
        let out = sched
            .map_parallel(&budget, vec![1u32, 2, 3, 4], move |outer| {
                let inner =
                    s_clone.map_parallel(&b_clone, vec![10u32, 20, 30], |i| Ok(outer + i))?;
                Ok::<u32, CompareError>(inner.into_iter().sum())
            })
            .unwrap();
        assert_eq!(out, vec![63, 66, 69, 72]);
        assert_eq!(budget.queued_tasks(), 0);
    }

    #[test]
    fn fatal_error_cancels_budget_and_releases_slots() {
        let sched = Scheduler::new(4).unwrap();
        let budget = BudgetTracker::new(BudgetConfig::default());
        let res: Result<Vec<u32>, CompareError> =
            sched.map_parallel(&budget, (0..32).collect(), |x| {
                if x == 3 {
                    Err(CompareError::InvalidInput("boom".to_string()))
                } else {
                    Ok(x)
                }
            });
        assert!(res.is_err());
        assert!(budget.is_cancelled());
        assert_eq!(budget.queued_tasks(), 0);
    }
}
