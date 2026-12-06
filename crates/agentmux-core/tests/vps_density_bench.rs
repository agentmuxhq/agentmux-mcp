use agentmux_core::bench::{run_acceptance_workflow, run_density_benchmark};

#[tokio::test]
async fn bench_50_bots_density_matrix_and_acceptance_workflow() {
    let density = run_density_benchmark(50, &[1, 2, 3], 10).await.unwrap();
    eprintln!("DENSITY REPORT: {}", serde_json::to_string_pretty(&density).unwrap());
    assert_eq!(density["configuredBots"], 50);
    let matrix = density["matrix"].as_array().unwrap();
    assert_eq!(matrix.len(), 3);
    for row in matrix {
        assert!(row["peakProcessTreeRssMb"].as_f64().unwrap() < 1500.0);
        assert!(row["uiRpcLatencyP95Ms"].as_f64().unwrap() < 1000.0);
    }

    let accept = run_acceptance_workflow().await.unwrap();
    eprintln!("ACCEPTANCE REPORT: {}", serde_json::to_string_pretty(&accept).unwrap());
    assert!(accept["takeoverPhoneLatencyMs"].as_f64().unwrap() < 1000.0);
}
