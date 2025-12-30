fn main() {
    pid1::Pid1Settings::new()
        .enable_log(true)
        .timeout(std::time::Duration::from_secs(1))
        .launch()
        .expect("Launch failed");
    println!("---------->>   Hello, world!");
}
