-- Bind ?1 to one live session. The output has one row per stored event.
WITH observations AS (
    SELECT *,
           ROW_NUMBER() OVER (
               PARTITION BY command, payflow_id, uid, guard_level, guard_start_time,
                            platform_timestamp, raw_price, quantity, raw_total_coin,
                            guard_source, guard_op_type, guard_unit, gift_id, name
               ORDER BY guard_counted DESC, id
           ) AS receipt_number
    FROM live_revenue_events
    WHERE live_session_id = ?1
      AND command IN ('GUARD_BUY', 'USER_TOAST_MSG', 'USER_TOAST_MSG_V2')
), eligible AS (
    SELECT * FROM observations WHERE payflow_id IS NULL OR receipt_number = 1
), links AS (
    SELECT g.id AS guard_id, t.id AS toast_id, 1 AS priority,
           CASE WHEN (g.uid IS NOT NULL AND t.uid IS NOT NULL AND g.uid <> t.uid)
                  OR (g.guard_level IS NOT NULL AND t.guard_level IS NOT NULL
                      AND g.guard_level <> t.guard_level)
                THEN 'payflow_conflict' ELSE 'matched_payflow' END AS method
    FROM eligible AS g
    JOIN eligible AS t ON t.payflow_id = g.payflow_id
    WHERE g.command = 'GUARD_BUY' AND t.command <> 'GUARD_BUY'
    UNION ALL
    SELECT g.id, t.id, 2, 'candidate_exact_start'
    FROM eligible AS g
    JOIN eligible AS t ON t.uid = g.uid AND t.guard_level = g.guard_level
                      AND t.guard_start_time = g.guard_start_time
    WHERE g.command = 'GUARD_BUY' AND t.command <> 'GUARD_BUY'
      AND (g.payflow_id IS NULL OR t.payflow_id IS NULL)
      AND g.uid NOT GLOB '*[^0-9]*' AND g.uid GLOB '*[1-9]*'
      AND g.guard_level IN (1, 2, 3) AND g.guard_start_time > 0
), directed AS (
    SELECT guard_id AS id, toast_id AS peer_id, priority, method FROM links
    UNION ALL
    SELECT toast_id, guard_id, priority, method FROM links
), ranked AS (
    SELECT *, DENSE_RANK() OVER (PARTITION BY id ORDER BY priority) AS preference
    FROM directed
), choices AS (
    SELECT id, COUNT(*) AS candidate_count, MIN(peer_id) AS peer_id, MIN(method) AS method
    FROM ranked WHERE preference = 1 GROUP BY id
), reciprocal AS (
    SELECT a.id, b.id AS peer_id, a.method
    FROM choices AS a
    JOIN choices AS b ON b.id = a.peer_id AND b.peer_id = a.id
    WHERE a.candidate_count = 1 AND b.candidate_count = 1
)
SELECT o.id, o.captured_at, o.command, o.name, o.uid, o.guard_level,
       o.quantity, o.raw_price, o.raw_total_coin, o.guard_unit,
       o.guard_start_time, o.platform_timestamp, o.payflow_id, o.guard_source,
       o.guard_op_type, o.guard_counted, o.accounted_cents,
       CASE WHEN o.payflow_id IS NOT NULL AND o.receipt_number > 1 THEN 'same_payflow_repeat'
            WHEN r.method IS NOT NULL THEN r.method
            WHEN c.id IS NOT NULL THEN 'ambiguous'
            ELSE 'unmatched' END AS match_status,
       COALESCE(c.candidate_count, 0) AS candidate_count,
       CASE WHEN r.method <> 'payflow_conflict' THEN r.peer_id END AS paired_event_id,
       CASE WHEN r.method <> 'payflow_conflict' THEN peer.raw_price END AS paired_raw_price
FROM observations AS o
LEFT JOIN choices AS c ON c.id = o.id
LEFT JOIN reciprocal AS r ON r.id = o.id
LEFT JOIN eligible AS peer ON peer.id = r.peer_id
ORDER BY o.id;
