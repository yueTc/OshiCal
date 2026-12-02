-- Bind ?1 to a session ID for diagnostics, or to a JSON array of IDs for the application.
-- The output has one row per stored guard/Toast event in the selected sessions.
WITH receipts AS (
    SELECT *,
           CASE WHEN command = 'GUARD_BUY' THEN 'guard' ELSE 'toast' END AS kind,
           CASE WHEN TRIM(payflow_id) NOT IN ('', '0') THEN TRIM(payflow_id) END AS flow,
           CASE WHEN TRIM(raw_price) GLOB '*[1-9]*'
                     AND TRIM(raw_price) NOT GLOB '*[^0-9]*'
                     AND CAST(CAST(TRIM(raw_price) AS INTEGER) AS TEXT) = LTRIM(TRIM(raw_price), '0')
                THEN CAST(TRIM(raw_price) AS INTEGER) END AS price
    FROM live_revenue_events
    WHERE live_session_id IN (
        SELECT value FROM json_each(CASE WHEN typeof(?1) = 'integer' THEN json_array(?1) ELSE ?1 END)
    ) AND command IN ('GUARD_BUY', 'USER_TOAST_MSG', 'USER_TOAST_MSG_V2')
), observations AS (
    SELECT *, ROW_NUMBER() OVER (
        receipt_key ORDER BY guard_counted DESC, id
    ) AS receipt_number, COUNT(*) FILTER (WHERE guard_counted = 1) OVER receipt_key AS counted_copies
    FROM receipts
    WINDOW receipt_key AS (
        PARTITION BY live_session_id, kind, flow, uid, guard_level, guard_start_time,
                     COALESCE(CAST(price AS TEXT), raw_price), quantity
    )
), eligible AS (
    SELECT *, COUNT(*) OVER (PARTITION BY live_session_id, kind, flow) AS flow_variants
    FROM observations
    WHERE flow IS NULL OR receipt_number = 1
), links AS (
    SELECT g.id AS guard_id, t.id AS toast_id, 1 AS priority,
           CASE WHEN (g.uid IS NOT NULL AND t.uid IS NOT NULL AND g.uid <> t.uid)
                  OR (g.guard_level IS NOT NULL AND t.guard_level IS NOT NULL
                      AND g.guard_level <> t.guard_level)
                  OR (g.guard_start_time > 0 AND t.guard_start_time > 0
                      AND g.guard_start_time <> t.guard_start_time)
                THEN 'payflow_conflict' ELSE 'matched_payflow' END AS method
    FROM eligible AS g
    JOIN eligible AS t ON t.live_session_id = g.live_session_id AND t.flow = g.flow
    WHERE g.kind = 'guard' AND t.kind = 'toast'
    UNION ALL
    SELECT g.id, t.id, 2, 'matched_exact_start'
    FROM eligible AS g
    JOIN eligible AS t ON t.live_session_id = g.live_session_id
                      AND t.uid = g.uid AND t.guard_level = g.guard_level
                      AND t.guard_start_time = g.guard_start_time
    WHERE g.kind = 'guard' AND t.kind = 'toast'
      AND (g.flow IS NULL OR t.flow IS NULL)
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
), resolved AS (
    SELECT o.id, o.live_session_id, o.captured_at, o.command, o.kind, o.name, o.uid, o.guard_level,
           o.quantity, o.raw_price, o.raw_total_coin, o.guard_unit, o.guard_start_time,
           o.platform_timestamp, o.payflow_id, o.guard_source, o.guard_op_type,
           o.guard_counted, o.accounted_cents,
           CASE WHEN o.flow IS NOT NULL AND o.receipt_number > 1 THEN 'same_payflow_repeat'
                WHEN (e.flow IS NOT NULL AND (e.flow_variants > 1 OR e.counted_copies > 1))
                  OR (peer.flow IS NOT NULL AND (peer.flow_variants > 1 OR peer.counted_copies > 1)) THEN 'ambiguous'
                WHEN r.method IS NOT NULL AND o.quantity > 0 AND peer.quantity > 0
                      AND o.quantity <> peer.quantity THEN 'quantity_conflict'
                WHEN r.method IS NOT NULL THEN r.method
                WHEN c.id IS NOT NULL THEN 'ambiguous'
                ELSE 'unmatched' END AS match_status,
           COALESCE(c.candidate_count, 0) AS candidate_count,
           peer.id AS peer_id, peer.raw_price AS peer_raw_price, peer.price AS peer_price
    FROM observations AS o
    LEFT JOIN eligible AS e ON e.id = o.id
    LEFT JOIN choices AS c ON c.id = o.id
    LEFT JOIN reciprocal AS r ON r.id = o.id
    LEFT JOIN eligible AS peer ON peer.id = r.peer_id
)
SELECT id, live_session_id, captured_at, command, name, uid, guard_level, quantity, raw_price,
       raw_total_coin, guard_unit, guard_start_time, platform_timestamp, payflow_id, guard_source,
       guard_op_type, guard_counted, accounted_cents, match_status, candidate_count,
       CASE WHEN match_status IN ('matched_payflow', 'matched_exact_start') THEN peer_id END AS paired_event_id,
       CASE WHEN match_status IN ('matched_payflow', 'matched_exact_start') THEN peer_raw_price END AS paired_raw_price,
       CASE WHEN kind = 'guard' AND guard_counted = 1 AND accounted_cents > 0 AND peer_price >= 10
                 AND match_status IN ('matched_payflow', 'matched_exact_start')
            THEN peer_price / 10 - accounted_cents ELSE 0 END AS adjustment_cents
FROM resolved
ORDER BY id
