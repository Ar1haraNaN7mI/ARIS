fn ratio(numerator, denominator) {
    if denominator == 0 { return "null"; }
    (numerator.to_float() / denominator.to_float()).to_string()
}

fn calculate(args) {
    if args.leads.type_of() != "i64" || args.customers.type_of() != "i64" {
        throw "leads and customers must be whole counts";
    }
    if args.ad_spend < 0 || args.revenue < 0 || args.leads < 0 || args.customers < 0 {
        throw "campaign totals must be nonnegative";
    }
    if args.customers > args.leads {
        throw "acquired customers must belong to the reported lead cohort";
    }
    let cpl = ratio(args.ad_spend, args.leads);
    let cpa = ratio(args.ad_spend, args.customers);
    let roas = ratio(args.revenue, args.ad_spend);
    let conversion = ratio(args.customers.to_float() * 100.0, args.leads);
    `{"cpl":${cpl},"cpa":${cpa},"roas":${roas},"lead_conversion_percent":${conversion}}`
}
