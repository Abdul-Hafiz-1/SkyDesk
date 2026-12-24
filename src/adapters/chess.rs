//! Structured Chess adapter wrapping SkyDesk's zero-dep FIDE rules engine (`crate::chess`)
//! and browser CDP DOM bridge (`crate::browser::chess_*`).

use crate::adapters::AppAdapter;
use crate::browser;
use crate::chess::{square_name, Board, ChessMove, PieceKind};
use serde_json::{json, Value};

pub struct ChessAdapter;

impl AppAdapter for ChessAdapter {
    fn name(&self) -> &'static str {
        "chess"
    }

    fn detect(&self) -> bool {
        browser::chess_read_board()
            .ok()
            .and_then(|v| v.get("ok").and_then(|x| x.as_bool()))
            .unwrap_or(false)
    }

    fn observe(&self) -> Result<Value, String> {
        let v = browser::chess_read_board()?;
        if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
            return Err(v.to_string());
        }
        Ok(v)
    }

    fn parse_state(&self, raw: &Value) -> Result<Value, String> {
        let fen = raw.get("fen").and_then(|x| x.as_str()).ok_or("Missing FEN in board observation.")?;
        let board = Board::from_fen(fen)?;
        let legal: Vec<String> = board.legal_moves().into_iter().map(|m| m.to_uci()).collect();
        Ok(json!({
            "fen": board.to_fen(),
            "placement": board.placement_fen(),
            "orientation": raw.get("orientation").and_then(|x| x.as_str()).unwrap_or("white"),
            "turn": if board.side_to_move == crate::chess::Color::White { "white" } else { "black" },
            "status": board.status(),
            "legal_moves_count": legal.len(),
            "obs_rev": crate::desktop_state::current_revision(),
        }))
    }

    fn validate_action(&self, state: &Value, action: &Value) -> Result<(), String> {
        let fen = state.get("fen").and_then(|x| x.as_str()).ok_or("Missing FEN in state.")?;
        let uci = action
            .get("move")
            .or_else(|| action.get("uci"))
            .and_then(|x| x.as_str())
            .ok_or("Chess action requires `move` (UCI).")?;
        let board = Board::from_fen(fen)?;
        let _ = board.apply_uci(uci)?;
        Ok(())
    }

    fn execute_action(&self, action: &Value) -> Result<Value, String> {
        let uci = action
            .get("move")
            .or_else(|| action.get("uci"))
            .and_then(|x| x.as_str())
            .ok_or("Chess action requires `move` (UCI).")?;
        let mv = ChessMove::from_uci(uci).ok_or_else(|| format!("Invalid UCI move: {uci}"))?;
        let promo = mv.promotion.map(|p| match p {
            PieceKind::Queen => "q",
            PieceKind::Rook => "r",
            PieceKind::Bishop => "b",
            PieceKind::Knight => "n",
            _ => "q",
        });
        browser::chess_make_move(&square_name(mv.from), &square_name(mv.to), promo)
    }

    fn verify_result(&self, before: &Value, action: &Value, after: &Value) -> Result<bool, String> {
        let fen_before = before.get("fen").and_then(|x| x.as_str()).ok_or("Missing before FEN.")?;
        let uci = action
            .get("move")
            .or_else(|| action.get("uci"))
            .and_then(|x| x.as_str())
            .ok_or("Missing move.")?;
        let expected = Board::from_fen(fen_before)?.apply_uci(uci)?;
        let obs_placement = after.get("placement").and_then(|x| x.as_str()).unwrap_or("");
        Ok(expected.placement_fen() == obs_placement)
    }

    fn recover(&self, err: &str) -> String {
        if err.to_lowercase().contains("mismatch") {
            "Board changed externally — stop stale move sequence, call `chess_read_board`, rebuild legal moves from fresh FEN.".into()
        } else {
            "Re-read the board DOM with `chess_read_board` and verify turn order & orientation before retrying.".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chess_adapter_validates_verifies_and_recovers() {
        let ad = ChessAdapter;
        assert_eq!(ad.name(), "chess");
        let raw0 = json!({"ok": true, "fen": Board::START_FEN, "orientation": "black"});
        let s0 = ad.parse_state(&raw0).unwrap();
        assert_eq!(s0["orientation"], "black");
        assert_eq!(s0["legal_moves_count"], 20);
        assert!(ad.validate_action(&s0, &json!({"move": "e2e4"})).is_ok());
        assert!(ad.validate_action(&s0, &json!({"move": "e2e5"})).is_err());

        let raw1 = json!({"ok": true, "fen": "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1", "orientation": "black"});
        let s1 = ad.parse_state(&raw1).unwrap();
        assert!(ad.verify_result(&s0, &json!({"move": "e2e4"}), &s1).unwrap());
        assert!(!ad.verify_result(&s0, &json!({"move": "d2d4"}), &s1).unwrap());
        assert!(ad.recover("board mismatch").contains("chess_read_board"));
    }
}
