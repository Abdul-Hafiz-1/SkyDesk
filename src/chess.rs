//! Pure-Rust FIDE-compliant chess rules engine (zero external GPL dependencies).
//!
//! Used as SkyDesk's deterministic rules & verification oracle for browser/CDP chess tasks:
//! - Full FEN parsing & serialization (placement, turn, castling KQkq, en passant, clocks).
//! - Orientation-aware square ↔ coordinate mapping (White or Black at bottom).
//! - Complete legal move generation: pawns (1/2-step, capture, en passant, promotion),
//!   knights, bishops, rooks, queens, king (castling through non-attacked squares),
//!   pin / self-check filtering, check, checkmate, stalemate.
//! - Rejects illegal moves cleanly before ever touching the browser.
//! - Reconciles unexpected board state changes instead of continuing stale move sequences.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    White,
    Black,
}

impl Color {
    pub fn opposite(self) -> Self {
        match self {
            Self::White => Self::Black,
            Self::Black => Self::White,
        }
    }

    pub fn fen_char(self) -> char {
        match self {
            Self::White => 'w',
            Self::Black => 'b',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PieceKind {
    Pawn,
    Knight,
    Bishop,
    Rook,
    Queen,
    King,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub color: Color,
    pub kind: PieceKind,
}

impl Piece {
    pub fn from_fen(c: char) -> Option<Self> {
        let color = if c.is_ascii_uppercase() { Color::White } else { Color::Black };
        let kind = match c.to_ascii_lowercase() {
            'p' => PieceKind::Pawn,
            'n' => PieceKind::Knight,
            'b' => PieceKind::Bishop,
            'r' => PieceKind::Rook,
            'q' => PieceKind::Queen,
            'k' => PieceKind::King,
            _ => return None,
        };
        Some(Self { color, kind })
    }

    pub fn to_fen(self) -> char {
        let c = match self.kind {
            PieceKind::Pawn => 'p',
            PieceKind::Knight => 'n',
            PieceKind::Bishop => 'b',
            PieceKind::Rook => 'r',
            PieceKind::Queen => 'q',
            PieceKind::King => 'k',
        };
        if self.color == Color::White { c.to_ascii_uppercase() } else { c }
    }
}

/// Square index `0..64`: `sq = rank * 8 + file`, where rank 0 = rank '1', file 0 = 'a'.
pub fn parse_square(s: &str) -> Option<usize> {
    let b = s.trim().as_bytes();
    if b.len() != 2 {
        return None;
    }
    let file = match b[0] {
        b'a'..=b'h' => (b[0] - b'a') as usize,
        _ => return None,
    };
    let rank = match b[1] {
        b'1'..=b'8' => (b[1] - b'1') as usize,
        _ => return None,
    };
    Some(rank * 8 + file)
}

pub fn square_name(sq: usize) -> String {
    let file = (b'a' + (sq % 8) as u8) as char;
    let rank = (b'1' + (sq / 8) as u8) as char;
    format!("{file}{rank}")
}

/// Maps visual `(col, row)` (`0..8`, top-left origin) on a rendered chessboard
/// to algebraic square name, respecting `orientation` (`White` or `Black` at bottom).
pub fn visual_cell_to_square(col: usize, row: usize, orientation: Color) -> Option<String> {
    if col >= 8 || row >= 8 {
        return None;
    }
    let (file, rank) = match orientation {
        Color::White => (col, 7 - row),
        Color::Black => (7 - col, row),
    };
    Some(square_name(rank * 8 + file))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChessMove {
    pub from: usize,
    pub to: usize,
    pub promotion: Option<PieceKind>,
}

impl ChessMove {
    pub fn to_uci(self) -> String {
        let mut s = format!("{}{}", square_name(self.from), square_name(self.to));
        if let Some(p) = self.promotion {
            s.push(match p {
                PieceKind::Queen => 'q',
                PieceKind::Rook => 'r',
                PieceKind::Bishop => 'b',
                PieceKind::Knight => 'n',
                _ => 'q',
            });
        }
        s
    }

    pub fn from_uci(uci: &str) -> Option<Self> {
        let s = uci.trim().to_ascii_lowercase();
        if s.len() != 4 && s.len() != 5 {
            return None;
        }
        let from = parse_square(&s[0..2])?;
        let to = parse_square(&s[2..4])?;
        let promotion = if s.len() == 5 {
            Some(match s.as_bytes()[4] {
                b'q' => PieceKind::Queen,
                b'r' => PieceKind::Rook,
                b'b' => PieceKind::Bishop,
                b'n' => PieceKind::Knight,
                _ => return None,
            })
        } else {
            None
        };
        Some(Self { from, to, promotion })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    pub squares: [Option<Piece>; 64],
    pub side_to_move: Color,
    pub castle_wk: bool,
    pub castle_wq: bool,
    pub castle_bk: bool,
    pub castle_bq: bool,
    pub en_passant: Option<usize>,
    pub halfmove: u32,
    pub fullmove: u32,
}

impl Board {
    pub const START_FEN: &'static str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    pub fn from_fen(fen: &str) -> Result<Self, String> {
        let parts: Vec<&str> = fen.split_whitespace().collect();
        if parts.len() < 2 {
            return Err("FEN must contain at least placement and side-to-move fields.".into());
        }
        let ranks: Vec<&str> = parts[0].split('/').collect();
        if ranks.len() != 8 {
            return Err("FEN placement must have exactly 8 ranks.".into());
        }
        let mut squares = [None; 64];
        for (ri, rstr) in ranks.iter().enumerate() {
            let rank = 7 - ri;
            let mut file = 0usize;
            for ch in rstr.chars() {
                if let Some(d) = ch.to_digit(10) {
                    file += d as usize;
                } else if let Some(p) = Piece::from_fen(ch) {
                    if file >= 8 {
                        return Err("FEN rank overflows 8 files.".into());
                    }
                    squares[rank * 8 + file] = Some(p);
                    file += 1;
                } else {
                    return Err(format!("Invalid FEN piece character: '{ch}'"));
                }
            }
            if file != 8 {
                return Err(format!("FEN rank '{rstr}' does not sum to 8 squares."));
            }
        }

        let side_to_move = match parts[1] {
            "w" => Color::White,
            "b" => Color::Black,
            other => return Err(format!("Invalid FEN active color: '{other}'")),
        };

        let castle = parts.get(2).copied().unwrap_or("-");
        let en_passant = match parts.get(3).copied().unwrap_or("-") {
            "-" => None,
            sq => parse_square(sq),
        };
        let halfmove = parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
        let fullmove = parts.get(5).and_then(|s| s.parse().ok()).unwrap_or(1);

        Ok(Self {
            squares,
            side_to_move,
            castle_wk: castle.contains('K'),
            castle_wq: castle.contains('Q'),
            castle_bk: castle.contains('k'),
            castle_bq: castle.contains('q'),
            en_passant,
            halfmove,
            fullmove,
        })
    }

    pub fn to_fen(&self) -> String {
        let mut placement = String::new();
        for ri in 0..8 {
            let rank = 7 - ri;
            let mut empty = 0;
            for file in 0..8 {
                match self.squares[rank * 8 + file] {
                    None => empty += 1,
                    Some(p) => {
                        if empty > 0 {
                            placement.push(char::from_digit(empty, 10).unwrap_or('1'));
                            empty = 0;
                        }
                        placement.push(p.to_fen());
                    }
                }
            }
            if empty > 0 {
                placement.push(char::from_digit(empty, 10).unwrap_or('1'));
            }
            if ri < 7 {
                placement.push('/');
            }
        }
        let mut castle = String::new();
        if self.castle_wk { castle.push('K'); }
        if self.castle_wq { castle.push('Q'); }
        if self.castle_bk { castle.push('k'); }
        if self.castle_bq { castle.push('q'); }
        if castle.is_empty() { castle.push('-'); }
        let ep = self.en_passant.map(square_name).unwrap_or_else(|| "-".into());
        format!("{placement} {} {castle} {ep} {} {}", self.side_to_move.fen_char(), self.halfmove, self.fullmove)
    }

    pub fn placement_fen(&self) -> String {
        self.to_fen().split_whitespace().next().unwrap_or("").to_string()
    }

    pub fn king_square(&self, color: Color) -> Option<usize> {
        self.squares
            .iter()
            .position(|p| matches!(p, Some(pc) if pc.color == color && pc.kind == PieceKind::King))
    }

    pub fn is_square_attacked(&self, target: usize, by: Color) -> bool {
        let tr = (target / 8) as i32;
        let tf = (target % 8) as i32;

        // Pawn attacks
        let pawn_rank = if by == Color::White { tr - 1 } else { tr + 1 };
        if (0..8).contains(&pawn_rank) {
            for df in [-1_i32, 1] {
                let pf = tf + df;
                if (0..8).contains(&pf) {
                    if let Some(p) = self.squares[(pawn_rank * 8 + pf) as usize] {
                        if p.color == by && p.kind == PieceKind::Pawn {
                            return true;
                        }
                    }
                }
            }
        }

        // Knight attacks
        for (dr, df) in [(-2, -1), (-2, 1), (-1, -2), (-1, 2), (1, -2), (1, 2), (2, -1), (2, 1)] {
            let (r, f) = (tr + dr, tf + df);
            if (0..8).contains(&r) && (0..8).contains(&f) {
                if let Some(p) = self.squares[(r * 8 + f) as usize] {
                    if p.color == by && p.kind == PieceKind::Knight {
                        return true;
                    }
                }
            }
        }

        // King attacks
        for dr in -1..=1 {
            for df in -1..=1 {
                if dr == 0 && df == 0 { continue; }
                let (r, f) = (tr + dr, tf + df);
                if (0..8).contains(&r) && (0..8).contains(&f) {
                    if let Some(p) = self.squares[(r * 8 + f) as usize] {
                        if p.color == by && p.kind == PieceKind::King {
                            return true;
                        }
                    }
                }
            }
        }

        // Orthogonal sliders (Rook / Queen)
        for (dr, df) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let (mut r, mut f) = (tr + dr, tf + df);
            while (0..8).contains(&r) && (0..8).contains(&f) {
                if let Some(p) = self.squares[(r * 8 + f) as usize] {
                    if p.color == by && matches!(p.kind, PieceKind::Rook | PieceKind::Queen) {
                        return true;
                    }
                    break;
                }
                r += dr;
                f += df;
            }
        }

        // Diagonal sliders (Bishop / Queen)
        for (dr, df) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let (mut r, mut f) = (tr + dr, tf + df);
            while (0..8).contains(&r) && (0..8).contains(&f) {
                if let Some(p) = self.squares[(r * 8 + f) as usize] {
                    if p.color == by && matches!(p.kind, PieceKind::Bishop | PieceKind::Queen) {
                        return true;
                    }
                    break;
                }
                r += dr;
                f += df;
            }
        }
        false
    }

    pub fn in_check(&self, color: Color) -> bool {
        self.king_square(color)
            .is_some_and(|ksq| self.is_square_attacked(ksq, color.opposite()))
    }

    fn apply_unchecked(&self, mv: ChessMove) -> Self {
        let mut next = self.clone();
        let Some(piece) = next.squares[mv.from] else {
            return next;
        };
        let target = next.squares[mv.to];
        next.squares[mv.from] = None;
        next.en_passant = None;

        // Halfmove clock
        if piece.kind == PieceKind::Pawn || target.is_some() {
            next.halfmove = 0;
        } else {
            next.halfmove += 1;
        }

        // En passant capture
        if piece.kind == PieceKind::Pawn && Some(mv.to) == self.en_passant && target.is_none() {
            let cap_sq = if piece.color == Color::White { mv.to - 8 } else { mv.to + 8 };
            next.squares[cap_sq] = None;
        }

        // Double pawn push sets en passant square
        if piece.kind == PieceKind::Pawn {
            let dr = (mv.to / 8) as i32 - (mv.from / 8) as i32;
            if dr.abs() == 2 {
                next.en_passant = Some((mv.from + mv.to) / 2);
            }
        }

        // Castling rook move
        if piece.kind == PieceKind::King {
            let df = (mv.to % 8) as i32 - (mv.from % 8) as i32;
            if df == 2 {
                // Kingside
                let r = mv.from / 8;
                next.squares[r * 8 + 5] = next.squares[r * 8 + 7];
                next.squares[r * 8 + 7] = None;
            } else if df == -2 {
                // Queenside
                let r = mv.from / 8;
                next.squares[r * 8 + 3] = next.squares[r * 8];
                next.squares[r * 8] = None;
            }
            if piece.color == Color::White {
                next.castle_wk = false;
                next.castle_wq = false;
            } else {
                next.castle_bk = false;
                next.castle_bq = false;
            }
        }

        // Update castling rights when rooks move or are captured
        for sq in [mv.from, mv.to] {
            match sq {
                0 => next.castle_wq = false,
                7 => next.castle_wk = false,
                56 => next.castle_bq = false,
                63 => next.castle_bk = false,
                _ => {}
            }
        }

        // Place moved (or promoted) piece
        let placed = match mv.promotion {
            Some(pk) => Piece { color: piece.color, kind: pk },
            None => piece,
        };
        next.squares[mv.to] = Some(placed);

        if self.side_to_move == Color::Black {
            next.fullmove += 1;
        }
        next.side_to_move = self.side_to_move.opposite();
        next
    }

    pub fn legal_moves(&self) -> Vec<ChessMove> {
        let us = self.side_to_move;
        let them = us.opposite();
        let mut pseudo = Vec::with_capacity(48);

        for from in 0..64 {
            let Some(p) = self.squares[from] else { continue };
            if p.color != us { continue; }
            let r = (from / 8) as i32;
            let f = (from % 8) as i32;

            match p.kind {
                PieceKind::Pawn => {
                    let dir = if us == Color::White { 1_i32 } else { -1 };
                    let start_rank = if us == Color::White { 1 } else { 6 };
                    let promo_rank = if us == Color::White { 7 } else { 0 };
                    let r1 = r + dir;
                    if (0..8).contains(&r1) {
                        let sq1 = (r1 * 8 + f) as usize;
                        if self.squares[sq1].is_none() {
                            if r1 == promo_rank {
                                for pk in [PieceKind::Queen, PieceKind::Rook, PieceKind::Bishop, PieceKind::Knight] {
                                    pseudo.push(ChessMove { from, to: sq1, promotion: Some(pk) });
                                }
                            } else {
                                pseudo.push(ChessMove { from, to: sq1, promotion: None });
                                let r2 = r + dir * 2;
                                if r == start_rank && self.squares[(r2 * 8 + f) as usize].is_none() {
                                    pseudo.push(ChessMove { from, to: (r2 * 8 + f) as usize, promotion: None });
                                }
                            }
                        }
                        for df in [-1_i32, 1] {
                            let nf = f + df;
                            if !(0..8).contains(&nf) { continue; }
                            let cap = (r1 * 8 + nf) as usize;
                            let is_ep = Some(cap) == self.en_passant;
                            let is_occ = self.squares[cap].is_some_and(|t| t.color == them);
                            if is_occ || is_ep {
                                if r1 == promo_rank {
                                    for pk in [PieceKind::Queen, PieceKind::Rook, PieceKind::Bishop, PieceKind::Knight] {
                                        pseudo.push(ChessMove { from, to: cap, promotion: Some(pk) });
                                    }
                                } else {
                                    pseudo.push(ChessMove { from, to: cap, promotion: None });
                                }
                            }
                        }
                    }
                }
                PieceKind::Knight => {
                    for (dr, df) in [(-2, -1), (-2, 1), (-1, -2), (-1, 2), (1, -2), (1, 2), (2, -1), (2, 1)] {
                        let (nr, nf) = (r + dr, f + df);
                        if (0..8).contains(&nr) && (0..8).contains(&nf) {
                            let to = (nr * 8 + nf) as usize;
                            if self.squares[to].is_none_or(|t| t.color == them) {
                                pseudo.push(ChessMove { from, to, promotion: None });
                            }
                        }
                    }
                }
                PieceKind::Bishop | PieceKind::Rook | PieceKind::Queen => {
                    let dirs: &[(i32, i32)] = match p.kind {
                        PieceKind::Bishop => &[(1, 1), (1, -1), (-1, 1), (-1, -1)],
                        PieceKind::Rook => &[(1, 0), (-1, 0), (0, 1), (0, -1)],
                        _ => &[(1, 1), (1, -1), (-1, 1), (-1, -1), (1, 0), (-1, 0), (0, 1), (0, -1)],
                    };
                    for &(dr, df) in dirs {
                        let (mut nr, mut nf) = (r + dr, f + df);
                        while (0..8).contains(&nr) && (0..8).contains(&nf) {
                            let to = (nr * 8 + nf) as usize;
                            match self.squares[to] {
                                None => pseudo.push(ChessMove { from, to, promotion: None }),
                                Some(t) => {
                                    if t.color == them {
                                        pseudo.push(ChessMove { from, to, promotion: None });
                                    }
                                    break;
                                }
                            }
                            nr += dr;
                            nf += df;
                        }
                    }
                }
                PieceKind::King => {
                    for dr in -1..=1 {
                        for df in -1..=1 {
                            if dr == 0 && df == 0 { continue; }
                            let (nr, nf) = (r + dr, f + df);
                            if (0..8).contains(&nr) && (0..8).contains(&nf) {
                                let to = (nr * 8 + nf) as usize;
                                if self.squares[to].is_none_or(|t| t.color == them) {
                                    pseudo.push(ChessMove { from, to, promotion: None });
                                }
                            }
                        }
                    }
                    // Castling (checks empty squares + king not in/through/into check!)
                    if !self.is_square_attacked(from, them) {
                        if us == Color::White && from == 4 {
                            if self.castle_wk
                                && self.squares[5].is_none()
                                && self.squares[6].is_none()
                                && matches!(self.squares[7], Some(rk) if rk.color == Color::White && rk.kind == PieceKind::Rook)
                                && !self.is_square_attacked(5, them)
                                && !self.is_square_attacked(6, them)
                            {
                                pseudo.push(ChessMove { from: 4, to: 6, promotion: None });
                            }
                            if self.castle_wq
                                && self.squares[3].is_none()
                                && self.squares[2].is_none()
                                && self.squares[1].is_none()
                                && matches!(self.squares[0], Some(rk) if rk.color == Color::White && rk.kind == PieceKind::Rook)
                                && !self.is_square_attacked(3, them)
                                && !self.is_square_attacked(2, them)
                            {
                                pseudo.push(ChessMove { from: 4, to: 2, promotion: None });
                            }
                        } else if us == Color::Black && from == 60 {
                            if self.castle_bk
                                && self.squares[61].is_none()
                                && self.squares[62].is_none()
                                && matches!(self.squares[63], Some(rk) if rk.color == Color::Black && rk.kind == PieceKind::Rook)
                                && !self.is_square_attacked(61, them)
                                && !self.is_square_attacked(62, them)
                            {
                                pseudo.push(ChessMove { from: 60, to: 62, promotion: None });
                            }
                            if self.castle_bq
                                && self.squares[59].is_none()
                                && self.squares[58].is_none()
                                && self.squares[57].is_none()
                                && matches!(self.squares[56], Some(rk) if rk.color == Color::Black && rk.kind == PieceKind::Rook)
                                && !self.is_square_attacked(59, them)
                                && !self.is_square_attacked(58, them)
                            {
                                pseudo.push(ChessMove { from: 60, to: 58, promotion: None });
                            }
                        }
                    }
                }
            }
        }

        pseudo
            .into_iter()
            .filter(|&mv| !self.apply_unchecked(mv).in_check(us))
            .collect()
    }

    pub fn apply_uci(&self, uci: &str) -> Result<Self, String> {
        let mv = ChessMove::from_uci(uci)
            .ok_or_else(|| format!("Invalid UCI move syntax: '{uci}'. Use e.g. 'e2e4' or 'e7e8q'."))?;
        let legal = self.legal_moves();
        let matched = legal
            .iter()
            .copied()
            .find(|l| l.from == mv.from && l.to == mv.to && l.promotion == mv.promotion)
            .or_else(|| {
                if mv.promotion.is_none() {
                    legal
                        .iter()
                        .copied()
                        .find(|l| l.from == mv.from && l.to == mv.to && l.promotion == Some(PieceKind::Queen))
                } else {
                    None
                }
            });
        let Some(valid_mv) = matched else {
            return Err(format!(
                "Illegal chess move '{uci}' for {} in position '{}'.",
                if self.side_to_move == Color::White { "White" } else { "Black" },
                self.placement_fen()
            ));
        };
        Ok(self.apply_unchecked(valid_mv))
    }

    pub fn status(&self) -> &'static str {
        let has_legal = !self.legal_moves().is_empty();
        if has_legal {
            if self.in_check(self.side_to_move) { "check" } else { "playing" }
        } else if self.in_check(self.side_to_move) {
            "checkmate"
        } else {
            "stalemate"
        }
    }

    /// Detects unexpected external board changes before attempting another move.
    pub fn reconcile_with_observed_placement(&self, observed_placement: &str) -> Result<(), String> {
        let expected = self.placement_fen();
        if expected == observed_placement.trim() {
            Ok(())
        } else {
            Err(format!(
                "Board state mismatch: expected '{expected}' but observed '{observed_placement}'. Stop stale move sequence and re-read position."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_four_ply_opening_illegal_move_orientation_and_reconcile() {
        let b0 = Board::from_fen(Board::START_FEN).unwrap();
        assert_eq!(b0.legal_moves().len(), 20);
        assert_eq!(b0.to_fen(), Board::START_FEN);

        // 4 legal plies: 1. e4 e5 2. Nf3 Nc6
        let b1 = b0.apply_uci("e2e4").unwrap();
        assert_eq!(b1.side_to_move, Color::Black);
        let b2 = b1.apply_uci("e7e5").unwrap();
        assert_eq!(b2.side_to_move, Color::White);
        let b3 = b2.apply_uci("g1f3").unwrap();
        let b4 = b3.apply_uci("b8c6").unwrap();
        assert_eq!(b4.placement_fen(), "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R");
        assert_eq!(b4.fullmove, 3);

        // Reject illegal moves cleanly without crashing
        assert!(b4.apply_uci("e4e6").is_err());
        assert!(b4.apply_uci("e7e5").is_err()); // wrong turn / occupied

        // Orientation mapping (White vs Black at bottom)
        assert_eq!(visual_cell_to_square(0, 7, Color::White).as_deref(), Some("a1"));
        assert_eq!(visual_cell_to_square(7, 0, Color::White).as_deref(), Some("h8"));
        assert_eq!(visual_cell_to_square(0, 7, Color::Black).as_deref(), Some("h8"));
        assert_eq!(visual_cell_to_square(7, 0, Color::Black).as_deref(), Some("a1"));

        // Reconcile rejects unexpected external board drift
        assert!(b4.reconcile_with_observed_placement(&b4.placement_fen()).is_ok());
        assert!(b4.reconcile_with_observed_placement(&b0.placement_fen()).is_err());
    }

    #[test]
    fn validates_castling_en_passant_promotion_and_checkmate() {
        // Castling both sides
        let c = Board::from_fen("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1").unwrap();
        assert!(c.apply_uci("e1g1").is_ok());
        assert!(c.apply_uci("e1c1").is_ok());
        // Cannot castle through attacked square f1
        let blocked = Board::from_fen("r3kr2/8/8/8/8/8/8/R3K2R w KQkq - 0 1").unwrap();
        assert!(blocked.apply_uci("e1g1").is_err());

        // En passant
        let ep = Board::from_fen("8/8/8/3pP3/8/8/8/4K2k w - d6 0 1").unwrap();
        let after_ep = ep.apply_uci("e5d6").unwrap();
        assert!(after_ep.squares[parse_square("d5").unwrap()].is_none());

        // Promotion
        let pr = Board::from_fen("7k/P7/8/8/8/8/8/4K3 w - - 0 1").unwrap();
        let after_pr = pr.apply_uci("a7a8q").unwrap();
        assert_eq!(
            after_pr.squares[parse_square("a8").unwrap()],
            Some(Piece { color: Color::White, kind: PieceKind::Queen })
        );

        // Fool's mate checkmate
        let m = Board::from_fen(Board::START_FEN)
            .unwrap()
            .apply_uci("f2f3")
            .unwrap()
            .apply_uci("e7e5")
            .unwrap()
            .apply_uci("g2g4")
            .unwrap()
            .apply_uci("d8h4")
            .unwrap();
        assert_eq!(m.status(), "checkmate");
        assert!(m.legal_moves().is_empty());
    }
}
