//! What is known of single games and cannot be told from their cartridges.
//!
//! From public lists of what each game's board has. By the letters of its
//! code: the two in the middle are the game's; where its countries differ,
//! all four are given.

use crate::cart::Kept;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub kept: Kept,
    /// It is in the lists: what is not said is not there.
    pub known: bool,
    /// It has a clock.
    pub clock: bool,
    /// What it can do with a controller's paks.
    pub rumble: bool,
    pub transfer: bool,
    pub pak: bool,
}

/// Kept in 512 bytes.
const EEPROM_4K: &str = "AB AD AG BD BH BK BM BV CH CR CT CU DU DY EA ER FG FH FW FX FY GE GV HF IC IJ JM K2 KA KI KT LB LR MI ML \
    MO MR MU MW N6 NA OS PG PW RA RC RS S3 S6 SA SC SM SN SS SU SV SW TB TC TJ TM TN TP TR TW VL VY WC WQ WR \
    WU XO NBCE NBCJ NBCP NGRX NMGE NMGP NWTJ NHAJ NBNJ NCGJ NDRJ NMSJ NPYJ NB6J NCXJ NDKJ NF2P NGLJ NGUJ NHPJ NIRJ NLLJ NMGD NPTJ NT6J NTXE NTXP NYKJ";
/// In 2 KB.
const EEPROM_16K: &str =
    "3D B7 CW CZ D2 D6 DO DP EP EV FU GC GT IM M8 MV MX NB NX PD PP R7 RZ UB YS ND3J ND4J NK4E NK4P NK4G";
/// In 32 KB of memory with a battery.
const SRAM: &str = "A2 AL B5 FZ G6 GP HY KG MF OB PS RE RI S4 SI T3 TE VP W2 WL WX YW ZL N3HJ NK4J NJ5J NJGJ NP6J NPAJ NPEJ NPMP NUMJ NUTJ NVBJ";
/// In 128 KB of flash memory.
const FLASH: &str = "AF CC CK DA JF KJ M6 MQ P2 P3 PF PH PN PO RH SQ T9 W4 ZS";
/// Kept nowhere, or in a Controller Pak.
const NOT_KEPT: &str = "22 2M 2P 2V 32 3P 3T 4W 64 7I 8I 8M 8W 9B 9C 9F 9H 9M AC AH AI AM AR AS AY B2 B3 B4 B6 B8 B9 BA BE BF BI \
    BJ BL BN BO BP BQ BR BS BU BW BX BY BZ C2 CB CD CE CF CG CL CO CS CX CY DC DE DF DH DK DL DM DN DQ DR DS \
    DT DW EG EL EN ET F2 F9 FB FD FF FL FO FQ FR FS G2 G5 GA GB GD GL GM GN GS GU GX H5 H9 HA HB HC HG HK HL \
    HM HN HO HP HS HT HV HW HX IB IR IS IV J2 J3 J5 JA JD JE JG JL JO JP JQ KE KK KM KR L2 LC LG LL M3 M4 M9 \
    MA MB MD ME MH MJ MK MM MP MS MT MY MZ N2 NC NL NM NR NS Ni O2 O7 OF OH OM OW P4 P6 P9 PA PB PC PE PK PL \
    PM PQ PR PT PU PX PY PZ Q2 Q8 Q9 QB QC QK R2 R3 R6 RD RG RK RO RP RR RT RU RV RW RX S2 SB SD SE SF SG SH \
    SJ SK SL SO SP ST SX SY SZ T2 T4 T6 TA TD TF TH TI TK TO TQ TS TT TU TX TY UM UT V2 V3 V8 VB VC VG VR W3 \
    W8 WA WB WD WF WG WI WK WM WN WO WP WS WV WW WZ X2 X3 XF XG Y2 YK YP ZO ABCD N3HE N3HP ND3E ND3P ND4E ND4P \
    NDZE NDZF NDZP NGRE NMGD NWTE NWTP";
/// Shakes a controller.
const RUMBLE: &str = "22 2M 2P 2V 32 3D 3H 3P 3T 4W 64 8M 9B 9C 9H 9M A2 AB AC AH AL AM AR AS B2 B3 B4 B5 B7 B8 BA BD BE BF \
    BH BI BK BL BN BP BQ BR BS BV BW BX BY BZ CB CC CD CE CG CH CK CL CO CS CT CW CZ D2 D3 D4 D6 DC DE DF DN \
    DO DP DT DU DW DY DZ EG EP ER EV F2 FB FD FF FG FH FL FO FQ FR FU FW FX FY FZ G2 G5 G6 GA GB GC GD GE GL \
    GM GR GT GU GX H9 HC HK HL HM HO HT HV HW HY IB IC IJ IR IS IV JA JD JF JG JQ K2 K4 KA KE KG KJ KK L2 LB \
    LC LG LL LR M3 M4 M6 M8 M9 MB MD MF MG MI ML MQ MR MT MU MV MW MX MY N2 NA NB NC NL NS NX O2 O7 OF OH \
    OS P2 P9 PB PD PG PR PS PT PX PY PZ Q2 Q8 Q9 QB QC QK R2 R3 R6 NRAE RC RD RE RG RH RO RP RR RS RU RV RW RZ \
    S6 SA SB SD SE SF SK SL SM SN SP SQ SS SU SV SX SZ T2 T4 TA TB TC TD TE TF TH TI TJ TK TQ TR TX TY UM UT \
    V2 V3 V8 VB VG VL VP VY W2 W3 W4 WB WC WD WF WG WI WK WL WM WN WO WP WQ WR WV WW WX WZ X3 XF XO YK YP YS \
    ZL ZO ZS";
/// Reads Game Boy cartridges.
const TRANSFER: &str = "B6 CG M8 MF ML P2 P3 P6 PA PD PO PS PT R7 S4 TB UB UM UT";
/// Keeps things in a Controller Pak.
const PAK: &str = "22 2M 2P 2V 32 3H 3P 3T 4W 64 7I 8I 8M 8W 9B 9C 9F 9H 9M A2 AB AC AF AG AH AI AM AR AS AY B2 B3 B4 B6 B8 \
    B9 BA BC BE BF BI BJ BL BM BO BP BQ BR BS BU BV BW BX BY BZ CD CE CG CL CO CR CS CU D3 D4 DA DC DE DH DM \
    DN DQ DS DT DW DY DZ EG ET F9 FB FD FF FG FL FO FQ FR FS FY G2 G5 GA GB GC GD GL GM GN GP GR GS GT GV GX \
    H5 H9 HC HG HK HL HM HN HO HS HT HV HW HX HY IS IV J2 J3 J5 JA JE JL JP KA KG KI KK KM KR KT L2 LC LG M4 \
    M9 MA MB MD MG MJ MM MR MS MU MX MY MZ N2 NB NC NL NM NR NS NX O2 O7 OB OF OM OS OW P2 P4 P6 P9 PA PB PC \
    PD PE PK PL PM PP PR PS PU PX PZ Q2 Q8 Q9 QB QC QK R2 R3 R6 RA RD RI RK RO RP RR RT RU RV RW RX S2 S3 S4 \
    SB SD SE SF SG SH SI SK SL SN SO SP ST SX SY SZ T2 T3 T4 TA TD TF TH TI TK TO TQ TR TS TT TU TW TY UB UT \
    V2 V3 V8 VC VG VP VR W3 W4 W8 WB WD WG WI WK WM WN WO WP WQ WR WS WT WV WW WX WZ X2 X3 XF XG Y2 YP YW ZO";

/// By the code in its header.
pub fn about(code: &str) -> About {
    let Some(game) = code.get(1..3) else {
        return About::default();
    };
    let on = |list: &str| list.split(' ').any(|c| c == game || c == code);
    let kept = match () {
        () if code == "CDZJ" => Kept::Sram768k,
        () if on(EEPROM_4K) => Kept::Eeprom4k,
        () if on(EEPROM_16K) => Kept::Eeprom16k,
        () if on(SRAM) => Kept::Sram,
        () if on(FLASH) => Kept::Flash,
        () => Kept::None,
    };
    About {
        kept,
        known: kept != Kept::None || on(NOT_KEPT),
        clock: code == "NAFJ",
        rumble: on(RUMBLE),
        transfer: on(TRANSFER),
        pak: on(PAK),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_code() {
        assert_eq!(about("NSME").kept, Kept::Eeprom4k);
        assert_eq!(about("NZLP").kept, Kept::Sram);
        assert_eq!(about("NP3E").kept, Kept::Flash);
        // The Japanese one has more room than the others.
        assert_eq!(about("ND3J").kept, Kept::Eeprom16k);
        assert_eq!(about("ND3E").kept, Kept::None);
        // Letters another game has too.
        assert_eq!(about("NDKJ").kept, Kept::Eeprom4k);
        assert_eq!(about("NP6J").kept, Kept::Sram);
        assert!(!about("NRAJ").rumble && about("NRAE").rumble);
        assert!(!about("    ").known && about("ND3E").known);
    }
}
