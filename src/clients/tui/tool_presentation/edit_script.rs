use super::{DiffLineKind, DiffRow, EditDiff};

/// Longest common subsequence line diff between recorded old/new text.
/// Common prefix/suffix lines are always kept exact as context.
pub fn line_diff(old: &str, new: &str) -> EditDiff {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    let mut ops: Vec<DiffOp<'_>> = Vec::new();
    for line in &old_lines[..prefix] {
        ops.push(DiffOp::Equal(line));
    }
    let exact = if old_mid.len().saturating_add(new_mid.len()) <= 1200 {
        ops.extend(myers_ops(old_mid, new_mid));
        true
    } else {
        for line in old_mid {
            ops.push(DiffOp::Remove(line));
        }
        for line in new_mid {
            ops.push(DiffOp::Add(line));
        }
        false
    };
    for line in &old_lines[old_lines.len() - suffix..] {
        ops.push(DiffOp::Equal(line));
    }

    let mut rows = Vec::with_capacity(ops.len());
    let mut additions = 0;
    let mut removals = 0;
    let mut old_ln = 0;
    let mut new_ln = 0;
    for op in ops {
        match op {
            DiffOp::Equal(line) => {
                old_ln += 1;
                new_ln += 1;
                rows.push(DiffRow::new(
                    DiffLineKind::Context,
                    Some(old_ln),
                    Some(new_ln),
                    display_diff_line(line),
                ));
            }
            DiffOp::Add(line) => {
                additions += 1;
                new_ln += 1;
                rows.push(DiffRow::new(
                    DiffLineKind::Addition,
                    None,
                    Some(new_ln),
                    display_diff_line(line),
                ));
            }
            DiffOp::Remove(line) => {
                removals += 1;
                old_ln += 1;
                rows.push(DiffRow::new(
                    DiffLineKind::Removal,
                    Some(old_ln),
                    None,
                    display_diff_line(line),
                ));
            }
        }
    }
    if additions == 0 && removals == 0 && old != new && !rows.is_empty() {
        let last = rows.pop().expect("checked non-empty");
        rows.push(DiffRow::new(
            DiffLineKind::Removal,
            last.old_line,
            None,
            &last.text,
        ));
        rows.push(DiffRow::new(
            DiffLineKind::Addition,
            None,
            last.new_line,
            &last.text,
        ));
        additions = 1;
        removals = 1;
    }
    EditDiff {
        additions,
        removals,
        exact,
        rows,
    }
}

enum DiffOp<'a> {
    Equal(&'a str),
    Add(&'a str),
    Remove(&'a str),
}

fn myers_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffOp<'a>> {
    let n = old.len();
    let m = new.len();
    let max = n + m;
    if max == 0 {
        return Vec::new();
    }
    let offset = max as isize;
    let mut v = vec![0usize; 2 * max + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut done_at = None;
    for d in 0..=max {
        trace.push(v.clone());
        let d_isize = d as isize;
        for k in (-d_isize..=d_isize).step_by(2) {
            let idx = (k + offset) as usize;
            let mut x = if k == -d_isize || (k != d_isize && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && old[x] == new[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                done_at = Some(d);
                break;
            }
        }
        if done_at.is_some() {
            break;
        }
    }
    let Some(done_at) = done_at else {
        return old
            .iter()
            .map(|line| DiffOp::Remove(line))
            .chain(new.iter().map(|line| DiffOp::Add(line)))
            .collect();
    };
    let mut x = n;
    let mut y = m;
    let mut ops = Vec::new();
    for d in (0..=done_at).rev() {
        if d == 0 {
            while x > 0 && y > 0 {
                x -= 1;
                y -= 1;
                ops.push(DiffOp::Equal(old[x]));
            }
            break;
        }
        let v = &trace[d];
        let d_isize = d as isize;
        let k = x as isize - y as isize;
        let prev_k = if k == -d_isize
            || (k != d_isize && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(DiffOp::Equal(old[x]));
        }
        if x == prev_x {
            y -= 1;
            ops.push(DiffOp::Add(new[y]));
        } else {
            x -= 1;
            ops.push(DiffOp::Remove(old[x]));
        }
    }
    ops.reverse();
    ops
}

fn display_diff_line(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}
